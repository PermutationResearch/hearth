//! A real OpenSSH server for the agent's tools: unprivileged, on a free
//! local port, trusting the harness user CA, logging in as the user running
//! the tests. Which certificate principals it accepts is a file the test
//! writes once it knows the machine's name, as a guest's would be.

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::TempDir;

pub struct TestSshd {
    pub dir: TempDir,
    pub addr: SocketAddr,
    /// `type base64`, as a machine record holds it.
    pub host_key: String,
    pub user: String,
    principals: PathBuf,
    child: Child,
}

impl TestSshd {
    pub fn start(ca_public_key: &Path) -> TestSshd {
        let dir = TempDir::new();
        let host = dir.0.join("host_ed25519");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&host)
            .status()
            .unwrap();
        assert!(made.success(), "ssh-keygen for the test host key");
        let host_key = std::fs::read_to_string(host.with_extension("pub"))
            .unwrap()
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let principals = dir.0.join("principals");
        std::fs::write(&principals, "").unwrap();
        std::fs::create_dir(dir.0.join("work")).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // MaxStartups: tests open many connections at once. OpenSSH's
        // default (10:30:100) drops some once ten are still authenticating,
        // which made the concurrent-edit test fail at random. Guests use the
        // same value (hearth-host's SSHD_DROPIN, images/nixos/guest.nix).
        let config = dir.0.join("sshd_config");
        std::fs::write(
            &config,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {host}\nPidFile {dir}/sshd.pid\n\
                 TrustedUserCAKeys {ca}\nAuthorizedPrincipalsFile {principals}\n\
                 AuthorizedKeysFile none\nPubkeyAuthentication yes\nPasswordAuthentication no\n\
                 KbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nLogLevel ERROR\n\
                 MaxStartups 64:30:128\n",
                host = host.display(),
                dir = dir.0.display(),
                ca = ca_public_key.display(),
                principals = principals.display(),
            ),
        )
        .unwrap();
        let log = std::fs::File::create(dir.0.join("sshd.log")).unwrap();
        let child = Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .expect("start sshd (tests need OpenSSH's sshd at /usr/sbin/sshd)");
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(addr).is_err() {
            assert!(
                Instant::now() < deadline,
                "sshd did not listen: {}",
                std::fs::read_to_string(dir.0.join("sshd.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        TestSshd {
            dir,
            addr,
            host_key,
            user,
            principals,
            child,
        }
    }

    /// Accept certificates for the test people on this machine (named by its
    /// host name): one principal per person, `<machine>.<login>`, as a real
    /// machine's principals files do. Their logins come from their emails.
    pub fn allow(&self, host_machine_name: &str) {
        let mut file = std::fs::File::create(&self.principals).unwrap();
        for login in ["alice", "bob", "carol", "dave"] {
            writeln!(
                file,
                "{}",
                hearth_control::people::principal(host_machine_name, login)
            )
            .unwrap();
        }
    }

    /// The thread's working directory, on the "machine".
    pub fn work(&self) -> PathBuf {
        self.dir.0.join("work")
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.0.join("sshd.log")).unwrap_or_default()
    }
}

impl Drop for TestSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Processes whose command line matches `pattern` (`pgrep -f`).
pub fn processes(pattern: &str) -> Vec<String> {
    let out = Command::new("pgrep")
        .args(["-a", "-f", pattern])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.contains("pgrep"))
        .map(str::to_owned)
        .collect()
}

/// Kill what a test left running on purpose.
pub fn kill(pattern: &str) {
    let _ = Command::new("pkill")
        .args(["-KILL", "-f", pattern])
        .status();
}
