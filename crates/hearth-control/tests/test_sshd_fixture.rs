//! The test sshd fixture (`common/sshd.rs`) holds its port from the moment
//! it is chosen: no test running alongside can take it before sshd serves
//! it, and what answers on it is the fixture's own sshd. It used to choose a
//! free port, let it go, then start sshd there; under a full parallel run
//! one test's SSH reached another test's sshd.
use crate::common;

use std::process::Command;

use common::TempDir;
use common::sshd::TestSshd;
use hearth_control::sshca::SshCa;

#[test]
fn nobody_can_take_the_port_before_the_fixture_serves_it() {
    let dir = TempDir::new();
    SshCa::ensure(&dir.0.join("ca")).unwrap();
    let mut taken = None;
    let sshd = TestSshd::start_racing(&dir.0.join("ca.pub"), |addr| {
        // Another test choosing the same port, as a parallel run can.
        taken = std::net::TcpListener::bind(addr).ok();
    });
    assert!(
        taken.is_none(),
        "another listener took the fixture's port {}",
        sshd.addr
    );
    // What answers is the fixture's own sshd, with its host key.
    let scan = Command::new("ssh-keyscan")
        .args(["-t", "ed25519", "-p"])
        .arg(sshd.addr.port().to_string())
        .arg("127.0.0.1")
        .output()
        .unwrap();
    let keys = String::from_utf8_lossy(&scan.stdout);
    assert!(
        keys.contains(&sshd.host_key),
        "the fixture's host key answers: {keys:?} {}",
        String::from_utf8_lossy(&scan.stderr)
    );
}
