//! The host's channel into a guest over Firecracker's vsock device. A test
//! thread plays Firecracker's side of the Unix socket (docs/vsock.md: the host
//! sends `CONNECT <port>\n`, Firecracker answers `OK <port>\n` when the guest
//! listens) and the guest's echo service.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{Host, HostConfig};
use hearth_host::jail::JailConfig;
use hearth_host::names::MAX_NAME_LEN;
use hearth_host::sys::FakeSys;
use hearth_host::vsock;

/// Linux's limit on a Unix socket path (108 bytes, with its NUL).
const SOCKET_PATH_MAX: usize = 107;

#[test]
fn relay_reports_an_input_read_failure() {
    struct FailedInput;
    impl Read for FailedInput {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("injected input failure"))
        }
    }
    let (stream, mut guest) = UnixStream::pair().unwrap();
    let guest_task = std::thread::spawn(move || {
        let mut received = Vec::new();
        guest.read_to_end(&mut received).unwrap();
    });
    let result = vsock::relay(stream, FailedInput, Vec::new());
    guest_task.join().unwrap();
    let error = result.unwrap_err();
    assert!(
        error.message().contains("injected input failure"),
        "{error}"
    );
}

#[test]
fn relay_reports_a_failed_write_to_the_guest() {
    let (stream, guest) = UnixStream::pair().unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut probe = stream.try_clone().unwrap();
    assert!(
        probe.write_all(b"probe").is_err(),
        "the fixture must make writes fail"
    );
    let (send, receive) = std::sync::mpsc::channel();
    let relay = std::thread::spawn(move || {
        let _ = send.send(vsock::relay(stream, &b"data"[..], Vec::new()));
    });
    let result = receive.recv_timeout(Duration::from_secs(2));
    drop(guest);
    relay.join().unwrap();
    assert!(result.expect("write failure must end the relay").is_err());
}

/// Accept one connection on `socket`: answer the handshake for `listening`,
/// then echo back in upper case.
fn fake_firecracker(socket: &Path, listening: u32) -> std::thread::JoinHandle<String> {
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut writer = stream;
        if line != format!("CONNECT {listening}\n") {
            return line; // Firecracker closes: nobody listens there.
        }
        writer.write_all(b"OK 1073741824\n").unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        writer.write_all(rest.to_uppercase().as_bytes()).unwrap();
        line
    })
}

/// [`fake_firecracker`] on a socket path too long to bind directly, as a
/// jailed Firecracker has (it binds the shorter path inside its jail):
/// bound here through its directory.
fn fake_firecracker_far_down(socket: &Path, listening: u32) -> std::thread::JoinHandle<String> {
    let dir = socket.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let dir = std::fs::File::open(dir).unwrap();
    let short = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        .join(socket.file_name().unwrap());
    fake_firecracker(&short, listening)
}

#[test]
fn a_connection_reaches_the_guest_port_and_carries_bytes_both_ways() {
    let tmp = TempDir::new();
    let socket = tmp.0.join("vsock.sock");
    let guest = fake_firecracker(&socket, 22);
    let stream = vsock::connect(&socket, 22).unwrap();
    let mut out = Vec::new();
    vsock::relay(stream, &b"ssh-2.0 hello\n"[..], &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "SSH-2.0 HELLO\n");
    assert_eq!(guest.join().unwrap(), "CONNECT 22\n");
}

#[test]
fn nobody_listening_is_an_error_not_a_hang() {
    let tmp = TempDir::new();
    let socket = tmp.0.join("vsock.sock");
    let guest = fake_firecracker(&socket, 22);
    let err = vsock::connect(&socket, 2222).unwrap_err();
    assert!(
        err.message().contains("not listening on vsock port 2222"),
        "{err}"
    );
    guest.join().unwrap();
    // No socket at all (machine not running): a clear error too.
    let err = vsock::connect(&tmp.0.join("absent.sock"), 22).unwrap_err();
    assert!(err.message().contains("is the machine running"), "{err}");
}

#[test]
fn the_control_plane_may_ask_only_for_ssh_into_a_named_machine() {
    assert_eq!(vsock::parse_connect("").unwrap(), None);
    assert_eq!(
        vsock::parse_connect("connect m-0123456789ab 22").unwrap(),
        Some(("m-0123456789ab".to_string(), 22))
    );
    for refused in [
        "connect m-0123456789ab 2375",
        "connect ../etc 22",
        "connect m-0123456789ab",
        "rm -rf /",
        "connect m-0123456789ab 22 extra",
    ] {
        assert!(vsock::parse_connect(refused).is_err(), "{refused}");
    }
}

#[test]
fn a_running_machine_is_reached_through_its_own_socket() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let err = host.connect("alpha", 22).unwrap_err();
    assert!(err.message().contains("not running"), "{err}");
    host.start("alpha").unwrap();
    let socket = host.vsock_socket("alpha").unwrap();
    assert_eq!(
        socket,
        host.layout().vsock_socket("alpha"),
        "unjailed: in its state directory"
    );
    let guest = fake_firecracker(&socket, 22);
    let stream = host.connect("alpha", 22).unwrap();
    let mut out = Vec::new();
    vsock::relay(stream, &b"ping"[..], &mut out).unwrap();
    assert_eq!(out, b"PING");
    guest.join().unwrap();
}

#[test]
fn a_socket_path_too_long_for_an_address_is_reached_through_its_directory() {
    let tmp = TempDir::new();
    let socket = tmp
        .0
        .join("d".repeat(60))
        .join("e".repeat(60))
        .join("vsock.sock");
    let guest = fake_firecracker_far_down(&socket, 22);
    assert!(socket.as_os_str().len() > SOCKET_PATH_MAX);
    assert!(
        UnixStream::connect(&socket).is_err(),
        "the path itself is too long to connect to"
    );
    let stream = vsock::connect(&socket, 22).unwrap();
    let mut out = Vec::new();
    vsock::relay(stream, &b"ping"[..], &mut out).unwrap();
    assert_eq!(out, b"PING");
    assert_eq!(guest.join().unwrap(), "CONNECT 22\n");
}

#[test]
fn a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root() {
    let tmp = TempDir::new();
    let name = format!("m{}", "x".repeat(MAX_NAME_LEN - 1));
    create(&host_with_image(&tmp), &name);
    let host = Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "/usr/bin/firecracker".into(),
            boot_timeout: Duration::from_secs(1),
            stop_timeout: Duration::from_millis(30),
        },
        FakeSys::new(),
    )
    .with_jailer(JailConfig {
        jailer: "/usr/bin/jailer".into(),
        base: tmp.0.join("jails"),
        uid_base: 100_000,
        gid_base: 200_000,
        cgroup_parent: "hearth".into(),
        memory_overhead_mib: 256,
        pids_max: 128,
    });
    host.start(&name).unwrap();
    let socket = host.vsock_socket(&name).unwrap();
    assert!(
        socket.as_os_str().len() > SOCKET_PATH_MAX,
        "{} bytes",
        socket.as_os_str().len()
    );
    let guest = fake_firecracker_far_down(&socket, 22);
    let stream = host.connect(&name, 22).unwrap();
    let mut out = Vec::new();
    vsock::relay(stream, &b"ping"[..], &mut out).unwrap();
    assert_eq!(out, b"PING");
    guest.join().unwrap();
}

#[test]
fn only_a_missing_or_refusing_socket_suggests_the_machine_is_stopped() {
    let tmp = TempDir::new();
    let err = vsock::connect(&tmp.0.join("absent.sock"), 22).unwrap_err();
    assert!(err.message().contains("is the machine running"), "{err}");
    // A path through a regular file is another fault (not a directory).
    let file = tmp.0.join("a-file");
    std::fs::write(&file, b"").unwrap();
    let err = vsock::connect(&file.join("vsock.sock"), 22).unwrap_err();
    assert!(!err.message().contains("is the machine running"), "{err}");
}

#[test]
fn connecting_a_running_guest_does_not_wait_for_the_host_mutation_lock() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let socket = host.vsock_socket("alpha").unwrap();
    let guest = fake_firecracker(&socket, 22);
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(host.layout().lock_file())
        .unwrap();
    lock.lock().unwrap();
    let (completed, completion) = std::sync::mpsc::channel();
    let connecting = std::thread::spawn(move || {
        let result = host.connect("alpha", 22).and_then(|stream| {
            let mut out = Vec::new();
            vsock::relay(stream, &b"ping"[..], &mut out)?;
            Ok(out)
        });
        let _ = completed.send(());
        result
    });
    let finished_while_locked = completion.recv_timeout(Duration::from_secs(2)).is_ok();
    // Release and join before asserting, including the old blocked behavior.
    drop(lock);
    let result = connecting.join();
    // If admission failed before dialing, wake the owned peer so it can join.
    drop(UnixStream::connect(&socket));
    let handshake = guest.join().unwrap();
    let output = result.unwrap().unwrap();
    assert_eq!(output, b"PING");
    assert_eq!(handshake, "CONNECT 22\n");
    assert!(
        finished_while_locked,
        "an unrelated lifecycle mutation must not block a running guest's connection"
    );
}

#[test]
fn a_dead_vmm_is_refused_without_recovering_its_machine_record() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let running = host.start("alpha").unwrap();
    let hearth_host::model::Power::Running { pid } = running.power else {
        panic!("fixture must start a VMM");
    };
    host.sys().kill_process(pid);
    let path = host.layout().machine_json("alpha");
    let original = std::fs::read_to_string(&path).unwrap();
    assert!(host.connect("alpha", 22).is_err());
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        original,
        "connection admission must not perform lifecycle recovery"
    );
}

#[test]
fn connection_admission_refuses_legacy_access_without_migrating_it() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let path = host.layout().machine_json("alpha");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["cert_access"] = serde_json::json!({
        "user_ca": common::access().user_ca,
        "principals": ["root"]
    });
    let legacy = serde_json::to_vec(&record).unwrap();
    std::fs::write(&path, &legacy).unwrap();
    let error = host.connect("alpha", 22).unwrap_err();
    assert!(error.message().contains("principals"), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), legacy);
    assert!(
        !host.layout().accounts_incomplete("alpha").exists(),
        "locked lifecycle admission owns legacy migration and quarantine"
    );
}

#[test]
fn a_record_cannot_admit_a_connection_for_another_machine_name() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    for name in ["alpha", "beta"] {
        create(&host, name);
        host.start(name).unwrap();
    }
    let beta = std::fs::read(host.layout().machine_json("beta")).unwrap();
    std::fs::write(host.layout().machine_json("alpha"), &beta).unwrap();
    let socket = host.vsock_socket("alpha").unwrap();
    let guest = fake_firecracker(&socket, 22);
    let error = host.connect("alpha", 22).err();
    // A refusal before dialing must still allow the owned peer to join.
    drop(UnixStream::connect(&socket));
    guest.join().unwrap();
    let error = error.expect("a different machine's record must not authorize this socket");
    assert!(error.message().contains("name does not match"), "{error}");
}

#[test]
fn connection_admission_requires_a_regular_machine_record() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let path = host.layout().machine_json("alpha");
    let target = tmp.0.join("record.json");
    std::fs::rename(&path, &target).unwrap();
    let original = std::fs::read(&target).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let error = host.connect("alpha", 22).unwrap_err();
    assert!(error.message().contains("not a regular file"), "{error}");
    assert_eq!(std::fs::read(target).unwrap(), original);
    assert!(
        std::fs::symlink_metadata(path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn connection_admission_refuses_multiple_matching_vmm_processes() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    hearth_host::sys::Sys::spawn_firecracker(
        host.sys(),
        Path::new("firecracker"),
        &host.layout().api_socket("alpha"),
        &host.layout().vm_config("alpha"),
        &host.layout().serial_log("alpha"),
    )
    .unwrap();
    let error = host.connect("alpha", 22).unwrap_err();
    assert!(error.message().contains("multiple VMM writers"), "{error}");
}

#[test]
fn connection_admission_refuses_a_stale_recorded_vmm_pid() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let path = host.layout().machine_json("alpha");
    let mut record: hearth_host::model::Machine =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record.power = hearth_host::model::Power::Running { pid: 999_999 };
    let stale = serde_json::to_vec(&record).unwrap();
    std::fs::write(&path, &stale).unwrap();
    let error = host.connect("alpha", 22).unwrap_err();
    assert!(error.message().contains("recorded VMM"), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), stale);
}
