#![cfg(target_os = "linux")]
use hearth_guest_session::*;
use std::fs::{File, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use uuid::Uuid;

struct Fixture {
    parent: PathBuf,
    replacement: PathBuf,
    run: Uuid,
    uid: GuestUid,
}
impl Fixture {
    fn new() -> Self {
        assert!(
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .any(|line| line.starts_with("Uid:\t0\t0\t")),
            "explicit root qualification required"
        );
        let uid = GuestUid::new(
            std::env::var("HEARTH_TEST_UID")
                .expect("provisioned fixture UID")
                .parse()
                .unwrap(),
        )
        .unwrap();
        let parent = PathBuf::from(format!(
            "/home/hthprovider20261018/bundle-state-{}",
            Uuid::new_v4().simple()
        ));
        let replacement = parent.with_extension("held");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::chown(&parent, Some(uid.get()), Some(uid.get())).unwrap();
        Self {
            parent,
            replacement,
            run: Uuid::new_v4(),
            uid,
        }
    }
    fn prepare(&self) -> Result<PreparedNativeState, LaunchError> {
        PreparedNativeState::prepare(File::open(&self.parent).unwrap(), self.run, self.uid)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.parent);
        let _ = std::fs::remove_dir_all(&self.replacement);
    }
}
#[test]
#[ignore = "requires parent-authorized root fixture account; no payload launch"]
fn native_state_preparation_holds_parent_and_leaves_run_leaf_for_adapter() {
    let f = Fixture::new();
    let prepared = f.prepare().expect("private owned parent with absent leaf");
    assert!(
        !prepared.leaf_path().exists(),
        "root must not precreate adapter state leaf"
    );
    std::fs::create_dir(prepared.leaf_path()).unwrap();
    assert!(f.parent.join(f.run.to_string()).is_dir());
}
#[test]
#[ignore = "requires parent-authorized root fixture account; no payload launch"]
fn native_state_preparation_refuses_existing_directory_and_symlink_even_dangling() {
    let f = Fixture::new();
    let leaf = f.parent.join(f.run.to_string());
    std::fs::create_dir(&leaf).unwrap();
    assert!(
        f.prepare().is_err(),
        "existing state must never be resumed implicitly"
    );
    std::fs::remove_dir(&leaf).unwrap();
    symlink("absent-target", &leaf).unwrap();
    assert!(f.prepare().is_err(), "dangling symlink is still a conflict");
}
#[test]
#[ignore = "requires parent-authorized root fixture account; no payload launch"]
fn native_state_preparation_cannot_be_retargeted_by_parent_path_replacement() {
    let f = Fixture::new();
    let original_inode = std::fs::metadata(&f.parent).unwrap().ino();
    let prepared = f.prepare().expect("held parent");
    std::fs::rename(&f.parent, &f.replacement).unwrap();
    std::fs::create_dir(&f.parent).unwrap();
    std::fs::create_dir(prepared.leaf_path()).unwrap();
    assert!(f.replacement.join(f.run.to_string()).is_dir());
    assert!(!f.parent.join(f.run.to_string()).exists());
    assert_eq!(
        std::fs::metadata(&f.replacement).unwrap().ino(),
        original_inode
    );
}
#[test]
#[ignore = "requires parent-authorized root fixture account; no payload launch"]
fn native_state_preparation_rejects_wrong_owner_and_shared_parent() {
    let f = Fixture::new();
    assert!(
        PreparedNativeState::prepare(
            File::open(&f.parent).unwrap(),
            f.run,
            GuestUid::new(f.uid.get() + 1).unwrap()
        )
        .is_err()
    );
    std::fs::set_permissions(&f.parent, Permissions::from_mode(0o750)).unwrap();
    assert!(f.prepare().is_err(), "native state parent must be private");
}
