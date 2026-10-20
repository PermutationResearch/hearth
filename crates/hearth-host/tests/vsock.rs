//! The host's channel into a guest over Firecracker's vsock device. A test
//! thread plays Firecracker's side of the Unix socket (docs/vsock.md: the host
//! sends `CONNECT <port>\n`, Firecracker answers `OK <port>\n` when the guest
//! listens) and the guest's echo service.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;

use common::{TempDir, create, host_with_image};
use hearth_host::vsock;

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
