//! The guest sshd drop-in as a real OpenSSH sshd reads it (`sshd -T`, the
//! effective configuration): Hearth's certificate settings, and a
//! `MaxStartups` high enough for one connection per tool call.
mod common;

use std::fs;
use std::process::Command;

use common::TempDir;
use hearth_host::host::{SSHD_DROPIN, SSHD_KEYS_DROPIN, SSHD_KEYS_DROPIN_NAME};

#[test]
fn a_real_sshd_reads_the_guest_drop_in() {
    let dir = TempDir::new();
    let conf = dir.0.join("sshd_config.d");
    fs::create_dir(&conf).unwrap();
    fs::write(conf.join("hearth.conf"), SSHD_DROPIN).unwrap();
    fs::write(conf.join(SSHD_KEYS_DROPIN_NAME), SSHD_KEYS_DROPIN).unwrap();
    let host = dir.0.join("host_key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&host)
        .status()
        .unwrap();
    assert!(made.success());
    // Like a stock Ubuntu sshd_config: the drop-ins first, then the rest.
    let config = dir.0.join("sshd_config");
    fs::write(
        &config,
        format!(
            "Include {}/*.conf\nHostKey {}\nUsePAM no\n",
            conf.display(),
            host.display()
        ),
    )
    .unwrap();
    let out = Command::new("/usr/sbin/sshd")
        .arg("-T")
        .arg("-f")
        .arg(&config)
        .output()
        .expect("run sshd -T (tests need OpenSSH's sshd at /usr/sbin/sshd)");
    let effective = String::from_utf8_lossy(&out.stdout).to_lowercase();
    assert!(
        out.status.success(),
        "sshd refused the drop-in: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for line in [
        "maxstartups 64:30:128",
        "trustedusercakeys /etc/ssh/hearth_user_ca.pub",
        "authorizedprincipalsfile /etc/ssh/hearth_principals/%u",
        "permituserenvironment no",
        "permituserrc no",
        "permitrootlogin forced-commands-only",
        "authorizedkeysfile /root/.ssh/authorized_keys",
    ] {
        assert!(
            effective.lines().any(|l| l == line),
            "sshd's effective configuration has `{line}`"
        );
    }
}
