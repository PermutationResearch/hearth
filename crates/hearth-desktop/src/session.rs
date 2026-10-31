//! The person's desktop session: an `Xvnc` display that also serves the
//! live view, a session D-Bus, the accessibility bus and a window manager,
//! all started as the person. Agent calls run with a scrubbed environment,
//! so nothing inherits `DISPLAY`: the session's addresses live in a file in
//! the person's 0700 state directory, where every call finds them.

use crate::envelope::{Code, Failure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long `start` waits for each part of the session to come up.
const START_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// The X display, `:<n>`.
    pub display: String,
    pub dbus_address: String,
    /// The VNC socket the live view connects to (a Unix socket in the state
    /// directory: no TCP port).
    pub vnc_socket: String,
    pub width: u16,
    pub height: u16,
    pub pids: Vec<u32>,
}

/// The person's state directory: `$HEARTH_DESKTOP_HOME`, else
/// `$HOME/.local/state/hearth-desktop`. Created 0700; refused if anyone else
/// can read it, since snapshots and screenshots are private.
pub fn state_dir() -> Result<PathBuf, Failure> {
    let dir = match std::env::var_os("HEARTH_DESKTOP_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = std::env::var_os("HOME")
                .ok_or_else(|| Failure::refused(Code::Internal, "HOME is not set"))?;
            PathBuf::from(home).join(".local/state/hearth-desktop")
        }
    };
    if !dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| {
                Failure::refused(
                    Code::Internal,
                    format!("cannot create {}: {e}", dir.display()),
                )
            })?;
    }
    let mode = fs::metadata(&dir)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", dir.display())))?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        return Err(Failure::refused(
            Code::PolicyDenied,
            format!(
                "{} is readable by others (mode {:o}); make it 0700",
                dir.display(),
                mode & 0o777
            ),
        ));
    }
    Ok(dir)
}

fn session_file(dir: &Path) -> PathBuf {
    dir.join("session.json")
}

/// Writes a private file atomically: a 0600 temporary file, then a rename.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", tmp.display())))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", path.display())))
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// The session's processes, in the order `start` records their pids, and
/// the log each writes.
const PARTS: [(&str, &str); 4] = [
    ("dbus-daemon", ""),
    ("Xvnc", "xvnc.log"),
    ("openbox", "openbox.log"),
    // Started by the session bus on first use, so it writes no log of ours.
    ("at-spi-bus-launcher", ""),
];

/// The recorded session and the first of its processes that has stopped.
fn recorded() -> Result<Option<(Session, Option<usize>)>, Failure> {
    let path = session_file(&state_dir()?);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(None);
    };
    let session: Session = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", path.display())))?;
    let dead = session.pids.iter().position(|&pid| !alive(pid));
    Ok(Some((session, dead)))
}

/// The running session, if there is one.
pub fn current() -> Result<Option<Session>, Failure> {
    Ok(recorded()?.and_then(|(session, dead)| dead.is_none().then_some(session)))
}

/// The running session, or why there isn't one: never started, or which
/// part of it has stopped and the end of its log.
pub fn require() -> Result<Session, Failure> {
    match recorded()? {
        None => Err(Failure::refused(
            Code::NoSession,
            "no desktop is running: start one with `hearth-desktop start`",
        )),
        Some((session, None)) => Ok(session),
        Some((session, Some(i))) => {
            let (name, log) = PARTS.get(i).copied().unwrap_or(("a desktop process", ""));
            let tail = if log.is_empty() {
                String::new()
            } else {
                let text = fs::read_to_string(state_dir()?.join(log)).unwrap_or_default();
                let lines: Vec<&str> = text.lines().rev().take(3).collect();
                format!(
                    "; its log ends: {}",
                    lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
                )
            };
            Err(Failure::refused(
                Code::NoSession,
                format!(
                    "the desktop's {name} (pid {}) has stopped{tail}; start it again with `hearth-desktop start`",
                    session.pids[i]
                ),
            ))
        }
    }
}

fn free_display() -> Result<u32, Failure> {
    (1..64)
        .find(|n| {
            !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
                && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
        })
        .ok_or_else(|| Failure::refused(Code::Internal, "no free X display between :1 and :63"))
}

fn spawn(cmd: &mut Command, log: &Path) -> Result<u32, Failure> {
    let out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", log.display())))?;
    let err = out
        .try_clone()
        .map_err(|e| Failure::refused(Code::Internal, e.to_string()))?;
    let program = cmd.get_program().to_string_lossy().into_owned();
    let child = cmd
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        // Its own process group: the session outlives this call.
        .process_group(0)
        .spawn()
        .map_err(|e| Failure::refused(Code::Internal, format!("cannot start {program}: {e}")))?;
    Ok(child.id())
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) -> Result<(), Failure> {
    let start = Instant::now();
    while start.elapsed() < START_WAIT {
        if ready() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Failure::refused(
        Code::Timeout,
        format!("{what} did not come up within {}s", START_WAIT.as_secs()),
    ))
}

/// Starts the session, or returns the one already running.
pub fn start(width: u16, height: u16) -> Result<Session, Failure> {
    if let Some(session) = current()? {
        return Ok(session);
    }
    let dir = state_dir()?;
    let n = free_display()?;
    let display = format!(":{n}");
    let vnc_socket = dir.join("vnc.sock");
    let _ = fs::remove_file(&vnc_socket);
    let mut pids = Vec::new();
    let result = (|| {
        // The session bus first; it prints its address and pid, then forks.
        let mut bus = Command::new("dbus-daemon")
            .args([
                "--session",
                "--fork",
                "--nopidfile",
                "--print-address=1",
                "--print-pid=1",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| {
                Failure::refused(Code::Internal, format!("cannot start dbus-daemon: {e}"))
            })?;
        let out = bus
            .stdout
            .take()
            .ok_or_else(|| Failure::refused(Code::Internal, "dbus-daemon gave no output"))?;
        let mut lines = BufReader::new(out).lines();
        let dbus_address = lines.next().and_then(Result::ok).unwrap_or_default();
        let dbus_pid: u32 = lines
            .next()
            .and_then(Result::ok)
            .and_then(|p| p.trim().parse().ok())
            .unwrap_or(0);
        // The parent exits once the daemon has forked.
        let _ = bus.wait();
        if dbus_address.is_empty() || dbus_pid == 0 {
            return Err(Failure::refused(
                Code::BusUnavailable,
                "dbus-daemon did not report its address",
            ));
        }
        pids.push(dbus_pid);

        pids.push(spawn(
            Command::new("Xvnc").args([
                display.as_str(),
                "-geometry",
                &format!("{width}x{height}"),
                "-depth",
                "24",
                "-SecurityTypes",
                "None",
                "-rfbport",
                "-1",
                "-rfbunixpath",
                &vnc_socket.to_string_lossy(),
                "-rfbunixmode",
                "0600",
                "-nolisten",
                "tcp",
                "-AlwaysShared",
            ]),
            &dir.join("xvnc.log"),
        )?);
        let x_socket = PathBuf::from(format!("/tmp/.X11-unix/X{n}"));
        wait_for("the X display", || x_socket.exists() && vnc_socket.exists())?;

        let env = [
            ("DISPLAY", display.as_str()),
            ("DBUS_SESSION_BUS_ADDRESS", dbus_address.as_str()),
        ];
        pids.push(spawn(
            Command::new("openbox").envs(env),
            &dir.join("openbox.log"),
        )?);
        let mut session = Session {
            display: display.clone(),
            dbus_address: dbus_address.clone(),
            vnc_socket: vnc_socket.to_string_lossy().into_owned(),
            width,
            height,
            pids: pids.clone(),
        };
        // The session bus starts the accessibility bus launcher itself the
        // first time anyone asks for `org.a11y.Bus`. Starting one here as
        // well raced it: two launchers fought for the name and the one this
        // session recorded could lose and exit. So only the bus starts it,
        // with the display in its activation environment, and the session
        // records whichever process owns the name.
        crate::atspi::set_activation_env(&session, &[("DISPLAY", display.as_str())])?;
        wait_for("the accessibility bus", || {
            crate::atspi::Desktop::connect(&session).is_ok()
        })?;
        let launcher = crate::atspi::a11y_bus_pid(&session)?;
        pids.push(launcher);
        session.pids.push(launcher);
        let json = serde_json::to_vec_pretty(&session)
            .map_err(|e| Failure::refused(Code::Internal, e.to_string()))?;
        write_private(&session_file(&dir), &json)?;
        Ok(session)
    })();
    if result.is_err() {
        kill(&pids);
    }
    result
}

fn kill(pids: &[u32]) {
    for pid in pids.iter().rev() {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status();
    }
}

/// Stops the session; returns whether one was running.
pub fn stop() -> Result<bool, Failure> {
    let dir = state_dir()?;
    let path = session_file(&dir);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(false);
    };
    let session: Session = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", path.display())))?;
    kill(&session.pids);
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(dir.join("snapshot.json"));
    Ok(true)
}

/// The environment an app needs to join this session and its
/// accessibility bus. Without a settings daemon, Chromium-based apps join
/// only when told to; Qt apps need their switch.
pub fn app_env(session: &Session) -> Vec<(&'static str, String)> {
    vec![
        ("DISPLAY", session.display.clone()),
        ("DBUS_SESSION_BUS_ADDRESS", session.dbus_address.clone()),
        ("ACCESSIBILITY_ENABLED", "1".into()),
        ("QT_ACCESSIBILITY", "1".into()),
        ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1".into()),
        ("GTK_A11Y", "atspi".into()),
    ]
}
