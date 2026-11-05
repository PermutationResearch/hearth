//! Disposable Firecracker test helper: drop all root identity before the runner.
use std::os::unix::process::CommandExt;
use std::process::Command;

unsafe extern "C" {
    fn setgroups(size: usize, groups: *const u32) -> i32;
    fn setgid(gid: u32) -> i32;
    fn setuid(uid: u32) -> i32;
    fn getgroups(size: i32, groups: *mut u32) -> i32;
    fn getgid() -> u32;
    fn getuid() -> u32;
}

fn main() {
    // SAFETY: scalar IDs are valid and a zero-length group list needs no pointer.
    let ok = unsafe {
        setgroups(0, std::ptr::null()) == 0
            && setgid(65534) == 0
            && setuid(65534) == 0
            && getgroups(0, std::ptr::null_mut()) == 0
            && getgid() == 65534
            && getuid() == 65534
    };
    if !ok {
        eprintln!("privilege drop failed: {}", std::io::Error::last_os_error());
        std::process::exit(1);
    }
    let error = Command::new("/hearth-script").arg("134217728").exec();
    eprintln!("sandbox runner failed to start: {error}");
    std::process::exit(1);
}
