//! A real OpenSSH server for the agent's tools: unprivileged, on a free
//! local port, trusting the harness user CA, logging in as the user running
//! the tests. Which certificate principals it accepts is a file the test
//! writes once it knows the machine's name, as a guest's would be.
//!
//! The port is bound once and held until the fixture is dropped ([`Served`]).
//! Choosing a free port, letting it go and starting sshd on it left a window
//! in which a test running alongside could take the same port; under a full
//! parallel run one test's SSH then reached another test's sshd ("REMOTE
//! HOST IDENTIFICATION HAS CHANGED").

use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::TempDir;

/// sshd serving a port this fixture holds: each connection the listener
/// accepts is handed to its own `sshd -i` (inetd mode, as a guest's vsock
/// connections are), so the port is never free while the fixture lives and
/// no limit on concurrent logins applies.
pub struct Served {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    sessions: Arc<Mutex<Vec<Child>>>,
    accept: Option<JoinHandle<()>>,
}

impl Served {
    /// Bind a free port and serve `config` on it, appending sshd's own
    /// messages to `log`.
    pub fn start(config: &Path, log: &Path) -> Served {
        Served::start_racing(config, log, |_| {})
    }

    /// [`Served::start`], calling `race` with the chosen address before the
    /// first connection is served: a test of the fixture tries to take the
    /// port there.
    pub fn start_racing(config: &Path, log: &Path, race: impl FnOnce(SocketAddr)) -> Served {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        race(addr);
        let stop = Arc::new(AtomicBool::new(false));
        let sessions = Arc::new(Mutex::new(Vec::<Child>::new()));
        let accept = {
            let (stop, sessions) = (stop.clone(), sessions.clone());
            let (config, log) = (config.to_path_buf(), log.to_path_buf());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let Ok(input) = stream.try_clone() else {
                        continue;
                    };
                    let errors = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log)
                        .unwrap();
                    let session = Command::new("/usr/sbin/sshd")
                        .args(["-i", "-e", "-f"])
                        .arg(&config)
                        .stdin(Stdio::from(OwnedFd::from(input)))
                        .stdout(Stdio::from(OwnedFd::from(stream)))
                        .stderr(errors)
                        .spawn()
                        .expect("start sshd (tests need OpenSSH's sshd at /usr/sbin/sshd)");
                    let mut sessions = sessions.lock().unwrap();
                    sessions.retain_mut(|s| matches!(s.try_wait(), Ok(None)));
                    sessions.push(session);
                }
            })
        };
        Served {
            addr,
            stop,
            sessions,
            accept: Some(accept),
        }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the stop.
        let _ = TcpStream::connect(self.addr);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        for mut session in self.sessions.lock().unwrap().drain(..) {
            let _ = session.kill();
            let _ = session.wait();
        }
    }
}

pub struct TestSshd {
    pub dir: TempDir,
    pub addr: SocketAddr,
    /// `type base64`, as a machine record holds it.
    pub host_key: String,
    pub user: String,
    principals: PathBuf,
    _served: Served,
}

impl TestSshd {
    pub fn start(ca_public_key: &Path) -> TestSshd {
        TestSshd::start_racing(ca_public_key, |_| {})
    }

    /// [`TestSshd::start`], calling `race` with the address once it is
    /// chosen and before it is served ([`Served::start_racing`]).
    pub fn start_racing(ca_public_key: &Path, race: impl FnOnce(SocketAddr)) -> TestSshd {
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
        // Each connection gets its own sshd (inetd mode), so OpenSSH's
        // MaxStartups throttling, which once made the concurrent-edit test
        // fail at random, does not apply here. Guests set MaxStartups
        // 64:30:128 (hearth-host's SSHD_DROPIN, images/nixos/guest.nix).
        let config = dir.0.join("sshd_config");
        std::fs::write(
            &config,
            format!(
                "HostKey {host}\n\
                 TrustedUserCAKeys {ca}\nAuthorizedPrincipalsFile {principals}\n\
                 AuthorizedKeysFile none\nPubkeyAuthentication yes\nPasswordAuthentication no\n\
                 KbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nLogLevel ERROR\n",
                host = host.display(),
                ca = ca_public_key.display(),
                principals = principals.display(),
            ),
        )
        .unwrap();
        let served = Served::start_racing(&config, &dir.0.join("sshd.log"), race);
        let addr = served.addr;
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
            _served: served,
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

    /// [`TestSshd::allow`] for one more machine, keeping the ones allowed
    /// already: the server then stands for both (a trial copy and its
    /// source share it). Returned as a function, for a fake host to call
    /// when it makes a disk.
    pub fn allower(&self) -> impl Fn(&str) + Send + Sync + 'static {
        let principals = self.principals.clone();
        move |host_machine_name: &str| {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&principals)
                .unwrap();
            for login in ["alice", "bob", "carol", "dave"] {
                writeln!(
                    file,
                    "{}",
                    hearth_control::people::principal(host_machine_name, login)
                )
                .unwrap();
            }
        }
    }

    /// Add a line to the server's `sshd_config`. Each connection starts its
    /// own sshd, so every later connection reads it; none open now does.
    pub fn add_config(&self, line: &str) {
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(self.dir.0.join("sshd_config"))
            .unwrap();
        writeln!(config, "{line}").unwrap();
    }

    /// The thread's working directory, on the "machine".
    pub fn work(&self) -> PathBuf {
        self.dir.0.join("work")
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.0.join("sshd.log")).unwrap_or_default()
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
