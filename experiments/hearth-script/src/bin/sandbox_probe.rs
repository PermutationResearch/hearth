//! Isolated Linux probe, built only for sandbox verification.
#[cfg(target_os = "linux")]
fn main() {
    use std::ffi::CString;
    let mut pipe = [-1; 2];
    // SAFETY: pipe points to two writable descriptors and the write buffer is valid.
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    assert_eq!(unsafe { libc::write(pipe[1], b"x".as_ptr().cast(), 1) }, 1);
    let missing = CString::new("/hearth-sandbox-probe-nonexistent").unwrap();
    hearth_script_experiment::sandbox::enter().expect("sandbox must install");

    let mut byte = 0u8;
    // SAFETY: the pointer is valid for one byte; the inherited descriptor was closed.
    let read = unsafe { libc::read(pipe[0], (&mut byte as *mut u8).cast(), 1) };
    assert_eq!(read, -1, "inherited descriptor must be closed");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EBADF)
    );

    // SAFETY: the socket arguments are ordinary scalar syscall arguments.
    let socket = unsafe { libc::syscall(libc::SYS_socket, libc::AF_INET, libc::SOCK_STREAM, 0) };
    assert_eq!(socket, -1, "socket must be denied");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "socket must fail with EPERM"
    );
    // SAFETY: missing is NUL terminated and valid for the syscall's duration.
    let open = unsafe {
        libc::syscall(
            libc::SYS_openat,
            libc::AT_FDCWD,
            missing.as_ptr(),
            libc::O_RDONLY,
            0,
        )
    };
    assert_eq!(open, -1, "openat must be denied");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "openat must fail with EPERM"
    );
    // SAFETY: a missing path and null argv/envp cannot start a program.
    let exec = unsafe {
        libc::syscall(
            libc::SYS_execve,
            missing.as_ptr(),
            std::ptr::null::<*const u8>(),
            std::ptr::null::<*const u8>(),
        )
    };
    assert_eq!(exec, -1, "execve must be denied");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "execve must fail with EPERM"
    );
    println!("HEARTH_SANDBOX_PROBE_PASS socket=denied open=denied exec=denied inherited_fd=closed");
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sandbox probe requires Linux");
    std::process::exit(1);
}
