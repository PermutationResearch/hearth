#![cfg(target_os = "linux")]
use hearth_guest_session::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, Permissions};
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use uuid::Uuid;
fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}
fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}
fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    mode(path, 0o444);
}
struct Fixture {
    root: PathBuf,
    replacement: PathBuf,
    installed: InstalledArtifact,
    document: Value,
}
impl Fixture {
    fn new() -> Self {
        assert!(
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .any(|l| l.starts_with("Uid:\t0\t0\t")),
            "explicit root qualification required"
        );
        let root = PathBuf::from(format!(
            "/var/lib/hearth-provider-test-bundle-{}",
            Uuid::new_v4().simple()
        ));
        let replacement = root.with_extension("held");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("lib")).unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        write(&root.join("hearth-acp"), b"fixed wrapper");
        mode(&root.join("hearth-acp"), 0o555);
        write(&root.join("bin/node"), b"fixed node");
        mode(&root.join("bin/node"), 0o555);
        write(&root.join("lib/vendor.js"), b"fixed vendor");
        symlink("bin/node", root.join("node-link")).unwrap();
        mode(&root.join("lib"), 0o555);
        mode(&root.join("bin"), 0o555);
        let document = json!({"version":2,"platform":"linux","architecture":"arm64","versions":{"node":"24.21.0","acp":"1.9.0","codex":"0.163.0","claudeAgentSdk":"0.3.302"},"productionAvailable":false,"requirements":[],"files":[
            {"kind":"file","path":"hearth-acp","sha256":digest(b"fixed wrapper")},
            {"kind":"file","path":"bin/node","sha256":digest(b"fixed node")},
            {"kind":"file","path":"lib/vendor.js","sha256":digest(b"fixed vendor")},
            {"kind":"symlink","path":"node-link","target":"bin/node","sha256":digest(b"symlink:bin/node")}
        ]});
        let installed = InstalledArtifact {
            artifact: Artifact {
                name: "test-whole-bundle".into(),
                sha256: String::new(),
            },
            executable: root.join("hearth-acp"),
            arguments: vec![],
            provider: "claude_agent".into(),
            immutable_files: vec![],
            bundle: Some(BundleInstall {
                root: root.clone(),
                entrypoint_sha256: digest(b"fixed wrapper"),
            }),
        };
        let mut f = Self {
            root,
            replacement,
            installed,
            document,
        };
        f.repin();
        mode(&f.root, 0o555);
        f
    }
    fn repin(&mut self) {
        let encoded = serde_json::to_vec(&self.document).unwrap();
        write(&self.root.join("manifest.json"), &encoded);
        self.installed.artifact.sha256 = digest(&encoded);
    }
    fn valid(&self) -> VerifiedBundle {
        VerifiedBundle::open(&self.installed).expect("root-owned readonly exact v2 inventory")
    }
    fn link(&mut self, target: &str) {
        std::fs::remove_file(self.root.join("node-link")).unwrap();
        symlink(target, self.root.join("node-link")).unwrap();
        self.document["files"][3]["target"] = json!(target);
        self.document["files"][3]["sha256"] = json!(digest(format!("symlink:{target}")));
        self.repin();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.replacement);
    }
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_holds_tree_and_separate_entrypoint_without_enabling_native() {
    let f = Fixture::new();
    let verified = f.valid();
    assert_eq!(verified.manifest().digest(), f.installed.artifact.sha256);
    let bound = verified
        .bind_launch_document(&f.installed.artifact, json!({"provider":"claude_agent"}))
        .unwrap();
    assert_eq!(
        bound["runtimeAdmission"]["manifestSha256"],
        f.installed.artifact.sha256
    );
    assert!(matches!(
        f.installed.native_execution_admission(),
        Err(LaunchError::Unqualified(_))
    ));
    std::fs::rename(&f.root, &f.replacement).unwrap();
    std::fs::create_dir(&f.root).unwrap();
    write(&f.root.join("hearth-acp"), b"substituted wrapper");
    let mut contents = Vec::new();
    verified
        .entrypoint()
        .try_clone()
        .unwrap()
        .read_to_end(&mut contents)
        .unwrap();
    assert_eq!(contents, b"fixed wrapper");
    assert!(verified.root_path().join("lib/vendor.js").is_file());
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_detects_vendor_mutation_with_unchanged_wrapper() {
    let f = Fixture::new();
    drop(f.valid());
    write(&f.root.join("lib/vendor.js"), b"changed vendor");
    assert!(
        VerifiedBundle::open(&f.installed).is_err(),
        "wrapper digest alone cannot pin vendor code"
    );
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_rejects_file_symlink_substitution_with_identical_v1_digest() {
    let f = Fixture::new();
    drop(f.valid());
    std::fs::remove_file(f.root.join("node-link")).unwrap();
    write(&f.root.join("node-link"), b"symlink:bin/node");
    assert!(
        VerifiedBundle::open(&f.installed).is_err(),
        "explicit v2 kind must distinguish identical digest preimages"
    );
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_requires_root_owned_readonly_files_and_directories() {
    let f = Fixture::new();
    drop(f.valid());
    for (path, bits) in [
        (f.root.clone(), 0o755),
        (f.root.join("lib"), 0o755),
        (f.root.join("bin/node"), 0o755),
    ] {
        mode(&path, bits);
        assert!(
            VerifiedBundle::open(&f.installed).is_err(),
            "entire bundle must be readonly before loader starts"
        );
        mode(&path, 0o555);
    }
    std::os::unix::fs::chown(f.root.join("lib/vendor.js"), Some(25000), Some(25000)).unwrap();
    assert!(
        VerifiedBundle::open(&f.installed).is_err(),
        "person-owned vendor file is untrusted"
    );
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_refuses_unlisted_hardlinked_and_escaping_or_unresolved_links() {
    let mut f = Fixture::new();
    drop(f.valid());
    write(&f.root.join("extra"), b"unlisted");
    assert!(VerifiedBundle::open(&f.installed).is_err());
    std::fs::remove_file(f.root.join("extra")).unwrap();
    let outside = f.root.with_extension("hardlink");
    std::fs::hard_link(f.root.join("bin/node"), &outside).unwrap();
    let rejected = VerifiedBundle::open(&f.installed).is_err();
    std::fs::remove_file(&outside).unwrap();
    assert!(rejected, "external hardlinks cannot alias pinned files");
    for target in ["/etc/passwd", "../escape", "missing", "node-link"] {
        f.link(target);
        assert!(
            VerifiedBundle::open(&f.installed).is_err(),
            "all targets must resolve in-tree without cycles"
        );
    }
}
#[test]
#[ignore = "requires parent-authorized root filesystem qualification; no execution"]
fn verified_bundle_enforces_file_and_tree_depth_bounds_before_reading_payloads() {
    let f = Fixture::new();
    drop(f.valid());
    let oversized = File::options()
        .write(true)
        .open(f.root.join("bin/node"))
        .unwrap();
    oversized.set_len(512 * 1024 * 1024 + 1).unwrap();
    drop(oversized);
    assert!(
        VerifiedBundle::open(&f.installed).is_err(),
        "oversized sparse file must be rejected before digest scan"
    );
    write(&f.root.join("bin/node"), b"fixed node");
    mode(&f.root.join("bin/node"), 0o555);
    let mut parent = f.root.clone();
    for _ in 0..65 {
        parent = parent.join("d");
        std::fs::create_dir(&parent).unwrap();
        mode(&parent, 0o555);
    }
    assert!(
        VerifiedBundle::open(&f.installed).is_err(),
        "even unlisted empty directories consume bounded depth"
    );
}
