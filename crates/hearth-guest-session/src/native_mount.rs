//! Internal signed managed-native handoff. Mount destinations are root-controlled.
use crate::*;
use crate::{rootfs, systemd};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

pub(crate) struct HeldNative {
    pub bundle: VerifiedBundle,
    pub state: PreparedNativeState,
}
fn identity(file: &File) -> LaunchResult<InodeIdentity> {
    let metadata = file.metadata()?;
    Ok(InodeIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}
fn source(file: &File) -> String {
    format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd())
}
impl HeldNative {
    pub fn admission(&self) -> LaunchResult<NativeAdmission> {
        Ok(NativeAdmission {
            bundle: identity(self.bundle.root_file())?,
            state_parent: identity(self.state.parent_file())?,
        })
    }
    pub fn properties(&self, handle: &SessionHandle) -> Vec<String> {
        let target = systemd::credential_dir(handle);
        vec![
            format!(
                "BindReadOnlyPaths={}:{}:norbind",
                source(self.bundle.root_file()),
                target.join("bundle").display()
            ),
            format!(
                "BindPaths={}:{}:norbind",
                source(self.state.parent_file()),
                target.join("person-state").display()
            ),
        ]
    }
}
pub(crate) struct MountedNative {
    pub bundle: VerifiedBundle,
    pub installed: InstalledArtifact,
    pub state_path: PathBuf,
    _state: PreparedNativeState,
}
fn check_mount_mode(file: &File, readonly: bool) -> LaunchResult<()> {
    let flags = rustix::fs::fstatvfs(file)
        .map_err(std::io::Error::from)?
        .f_flag;
    if flags.contains(rustix::fs::StatVfsMountFlags::RDONLY) != readonly {
        return Err(LaunchError::Invalid("native held mount mode mismatch"));
    }
    Ok(())
}
fn check_identity(file: &File, expected: &InodeIdentity) -> LaunchResult<()> {
    if identity(file)? != *expected {
        return Err(LaunchError::Invalid("native mounted inode mismatch"));
    }
    Ok(())
}
/// A readonly directory mode is not a readonly mount. Check the kernel mount record.
fn require_mount(path: &Path, readonly: bool) -> LaunchResult<()> {
    let mut bytes = Vec::new();
    File::open("/proc/self/mountinfo")?
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(LaunchError::Invalid("mount table bound"));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| LaunchError::Invalid("mount table UTF-8"))?;
    let expected = path
        .to_str()
        .ok_or(LaunchError::Invalid("mounted path UTF-8"))?;
    let matched = text.lines().any(|line| {
        let fields: Vec<_> = line.split_whitespace().take(6).collect();
        fields.len() == 6
            && fields[4] == expected
            && fields[5]
                .split(',')
                .any(|flag| flag == if readonly { "ro" } else { "rw" })
    });
    if !matched {
        return Err(LaunchError::Invalid(
            "required native unit mount missing or wrong mode",
        ));
    }
    Ok(())
}
pub(crate) fn verify(
    installed: &InstalledArtifact,
    envelope: &AdmissionEnvelope,
    handle: &SessionHandle,
) -> LaunchResult<MountedNative> {
    let admission = envelope
        .native_admission
        .as_ref()
        .ok_or(LaunchError::Invalid("native inode admission required"))?;
    let private = systemd::credential_dir(handle);
    let parent = rootfs::root_dir(&private)?;
    let bundle_path = private.join("bundle");
    let state_parent_path = private.join("person-state");
    require_mount(&bundle_path, true)?;
    require_mount(&state_parent_path, false)?;
    let mut mounted = installed.clone();
    mounted.executable = bundle_path.join("hearth-acp");
    mounted
        .bundle
        .as_mut()
        .ok_or(LaunchError::Invalid("native installed bundle required"))?
        .root = bundle_path;
    let bundle = VerifiedBundle::open(&mounted)?;
    check_identity(bundle.root_file(), &admission.bundle)?;
    check_mount_mode(bundle.root_file(), true)?;
    let state = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(rootfs::fd_path(&parent).join("person-state"))?;
    check_identity(&state, &admission.state_parent)?;
    check_mount_mode(&state, false)?;
    let binding = &envelope.lease.claims.binding;
    let state = PreparedNativeState::prepare(state, binding.run, binding.uid)?;
    Ok(MountedNative {
        bundle,
        installed: mounted,
        state_path: state_parent_path.join(binding.run.to_string()),
        _state: state,
    })
}
