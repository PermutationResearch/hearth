//! `RealSys::wait_for_tcp` is the last step of every machine start: what it
//! adds after the guest's sshd listens is added to every start and wake.

use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use hearth_host::sys::{RealSys, Sys};

#[test]
fn a_port_that_opens_is_noticed_at_once() {
    let mut late = Vec::new();
    for delay in [60, 120, 180, 240, 300] {
        // A free port: bound once to learn its number, then closed.
        let addr: SocketAddr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let guest = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(delay));
            let listener = TcpListener::bind(addr).unwrap();
            (Instant::now(), listener)
        });
        RealSys.wait_for_tcp(addr, Duration::from_secs(10)).unwrap();
        let noticed = Instant::now();
        let (opened, _listener) = guest.join().unwrap();
        late.push(noticed.saturating_duration_since(opened));
    }
    late.sort();
    assert!(
        late[2] < Duration::from_millis(100),
        "a ready guest was noticed late: {late:?}"
    );
}

#[test]
fn a_port_that_never_opens_ends_at_the_deadline() {
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let begun = Instant::now();
    let refused = RealSys.wait_for_tcp(addr, Duration::from_millis(300));
    assert!(refused.is_err());
    assert!(begun.elapsed() >= Duration::from_millis(300));
    assert!(begun.elapsed() < Duration::from_secs(3));
}
