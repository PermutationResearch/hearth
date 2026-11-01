//! `hearth-desktop`: one command per call, one JSON object on stdout.
//! Exit 0 when it worked, 1 for a reported failure, 2 for bad arguments.

use hearth_desktop::act::{self, Kind, Request};
use hearth_desktop::atspi::Desktop;
use hearth_desktop::envelope::{self, Code, Failure};
use hearth_desktop::session::{self, Session};
use hearth_desktop::snapshot::{self, Options};
use hearth_desktop::x11::Display;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: hearth-desktop <command> [options]
  start [--width 1280] [--height 800]   start the desktop, or show the one running
  stop
  status                                 the session and the apps on its accessibility bus
  windows                                every app window
  launch [--wait-app NAME] -- COMMAND…   start an app in the desktop
  snapshot [--app A] [--window W] [--bounds] [--all]
  find NAME [--app A] [--window W]       actionable elements whose name or role contains NAME
  get REF                                one element of the latest snapshot
  act click|select|toggle|type|set-value|focus|scroll-to REF [--text T] [--physical]
  press KEYS                             e.g. ctrl+s, Return, shift+Tab
  wait (--window T | --text T) [--app A] [--timeout-ms 10000]
  screenshot [--out FILE]                the whole screen as a PNG
  vnc                                    relay stdin and stdout to the desktop's VNC socket (raw bytes; errors on stderr)";

/// Flags that take no value.
const SWITCHES: &[&str] = &["bounds", "all", "physical"];
/// The longest a `wait` may be asked to wait.
const MAX_WAIT: Duration = Duration::from_secs(60);

struct Args {
    positional: Vec<String>,
    flags: BTreeMap<String, Option<String>>,
    /// Everything after `--`, verbatim.
    rest: Vec<String>,
}

impl Args {
    fn parse(raw: Vec<String>) -> Result<Args, Failure> {
        let mut args = Args {
            positional: Vec::new(),
            flags: BTreeMap::new(),
            rest: Vec::new(),
        };
        let mut it = raw.into_iter();
        while let Some(a) = it.next() {
            if a == "--" {
                args.rest = it.collect();
                break;
            }
            if let Some(flag) = a.strip_prefix("--") {
                if SWITCHES.contains(&flag) {
                    args.flags.insert(flag.to_owned(), None);
                } else {
                    let value = it.next().ok_or_else(|| {
                        Failure::refused(Code::InvalidArgs, format!("--{flag} needs a value"))
                    })?;
                    args.flags.insert(flag.to_owned(), Some(value));
                }
            } else {
                args.positional.push(a);
            }
        }
        Ok(args)
    }

    fn get(&self, flag: &str) -> Option<&str> {
        self.flags.get(flag).and_then(|v| v.as_deref())
    }

    fn on(&self, flag: &str) -> bool {
        self.flags.contains_key(flag)
    }

    fn number<T: std::str::FromStr>(&self, flag: &str, default: T) -> Result<T, Failure> {
        match self.get(flag) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| {
                Failure::refused(Code::InvalidArgs, format!("--{flag} {v:?} is not a number"))
            }),
        }
    }

    fn arg(&self, i: usize, what: &str) -> Result<&str, Failure> {
        self.positional
            .get(i)
            .map(String::as_str)
            .ok_or_else(|| Failure::refused(Code::InvalidArgs, format!("missing {what}")))
    }
}

fn connected() -> Result<(Session, Desktop), Failure> {
    let session = session::require()?;
    let desktop = Desktop::connect(&session)?;
    Ok((session, desktop))
}

fn session_json(s: &Session) -> Value {
    json!({"display": s.display, "vnc_socket": s.vnc_socket, "width": s.width, "height": s.height})
}

fn windows_json(desktop: &Desktop) -> Result<Value, Failure> {
    Ok(Value::Array(
        snapshot::windows(desktop)?
            .into_iter()
            .map(|w| json!({"app": w.app, "window": w.title, "active": w.active}))
            .collect(),
    ))
}

fn run(command: &str, args: &Args) -> Result<Value, Failure> {
    match command {
        "start" => {
            let width = args.number("width", 1280u16)?;
            let height = args.number("height", 800u16)?;
            if !(320..=3840).contains(&width) || !(240..=2160).contains(&height) {
                return Err(Failure::refused(
                    Code::InvalidArgs,
                    "the size must be between 320x240 and 3840x2160",
                ));
            }
            Ok(session_json(&session::start(width, height)?))
        }
        "stop" => Ok(json!({"stopped": session::stop()?})),
        "status" => match session::current()? {
            None => Ok(json!({"running": false})),
            Some(s) => {
                let desktop = Desktop::connect(&s)?;
                let mut data = session_json(&s);
                data["running"] = json!(true);
                data["windows"] = windows_json(&desktop)?;
                Ok(data)
            }
        },
        "windows" => windows_json(&connected()?.1),
        "launch" => launch(args),
        "snapshot" | "find" => {
            let (_, desktop) = connected()?;
            let window = snapshot::choose(
                snapshot::windows(&desktop)?,
                args.get("app"),
                args.get("window"),
            )?;
            let options = Options {
                bounds: args.on("bounds"),
                all: args.on("all"),
                find: (command == "find")
                    .then(|| args.arg(0, "the name to find").map(str::to_owned))
                    .transpose()?,
                save: true,
            };
            snapshot::take(&desktop, &window, &options)
        }
        "get" => {
            let (_, desktop) = connected()?;
            let (_, element) = snapshot::resolve(&desktop, args.arg(0, "a reference")?)?;
            let obj = hearth_desktop::atspi::Obj {
                bus: element.bus.clone(),
                path: element.path.clone(),
            };
            let states = desktop.states(&obj)?;
            let mut data = json!({"role": element.role, "name": desktop.name(&obj).unwrap_or_default(),
                                  "shown": states.shown(), "usable": states.usable()});
            if let Ok(b) = desktop.extents(&obj) {
                data["bounds"] = json!([b.0, b.1, b.2, b.3]);
            }
            if snapshot::is_secret(&element.role) {
                data["value"] = json!("(withheld)");
            } else if let Ok(t) = desktop.text(&obj) {
                data["value"] = json!(t);
            } else if let Ok(v) = desktop.value(&obj) {
                data["value"] = json!(v);
            }
            Ok(data)
        }
        "act" => {
            let kind_name = args.arg(0, "what to do (click, type, …)")?;
            let kind = Kind::parse(kind_name).ok_or_else(|| {
                Failure::refused(Code::InvalidArgs, format!("unknown action {kind_name:?}"))
            })?;
            let (session, desktop) = connected()?;
            let (map, element) = snapshot::resolve(&desktop, args.arg(1, "a reference")?)?;
            let request = Request {
                kind,
                text: args.get("text"),
                physical: args.on("physical"),
            };
            let outcome = act::run(&session, &desktop, &map.window, &element, &request)?;
            Ok(json!({"delivery": outcome.delivery, "detail": outcome.detail}))
        }
        "press" => {
            let session = session::require()?;
            let outcome = act::press(&session, args.arg(0, "the keys")?)?;
            Ok(json!({"delivery": outcome.delivery, "detail": outcome.detail}))
        }
        "wait" => wait(args),
        "screenshot" => {
            let session = session::require()?;
            let out = match args.get("out") {
                Some(path) => std::path::PathBuf::from(path),
                None => session::state_dir()?.join("screenshot.png"),
            };
            let (width, height) = Display::connect(&session)?.screenshot(&out)?;
            Ok(json!({"path": out, "width": width, "height": height}))
        }
        _ => Err(Failure::refused(
            Code::InvalidArgs,
            format!("unknown command {command:?}"),
        )),
    }
}

fn launch(args: &Args) -> Result<Value, Failure> {
    let (program, rest) = args
        .rest
        .split_first()
        .ok_or_else(|| Failure::refused(Code::InvalidArgs, "launch needs `-- COMMAND …`"))?;
    let session = session::require()?;
    let log = session::state_dir()?.join("apps.log");
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log)
        .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", log.display())))?;
    let err = out
        .try_clone()
        .map_err(|e| Failure::refused(Code::Internal, e.to_string()))?;
    let child = Command::new(program)
        .args(rest)
        .envs(session::app_env(&session))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|e| Failure::refused(Code::AppNotFound, format!("cannot start {program}: {e}")))?;
    let mut data = json!({"pid": child.id()});
    if let Some(app) = args.get("wait-app") {
        let desktop = Desktop::connect(&session)?;
        let timeout = Duration::from_millis(args.number("timeout-ms", 15_000u64)?).min(MAX_WAIT);
        let found = poll(timeout, || {
            Ok(snapshot::windows(&desktop)?
                .iter()
                .any(|w| w.app.to_lowercase().contains(&app.to_lowercase())))
        })?;
        if !found {
            // The app was started; only the wait timed out.
            return Err(Failure::uncertain(
                Code::Timeout,
                format!(
                    "started pid {}, but no window of {app:?} appeared",
                    child.id()
                ),
            ));
        }
        data["windows"] = windows_json(&desktop)?;
    }
    Ok(data)
}

fn poll(
    timeout: Duration,
    mut done: impl FnMut() -> Result<bool, Failure>,
) -> Result<bool, Failure> {
    let start = Instant::now();
    loop {
        if done()? {
            return Ok(true);
        }
        if start.elapsed() >= timeout {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn wait(args: &Args) -> Result<Value, Failure> {
    let (_, desktop) = connected()?;
    let timeout = Duration::from_millis(args.number("timeout-ms", 10_000u64)?).min(MAX_WAIT);
    let started = Instant::now();
    let found = match (args.get("window"), args.get("text")) {
        (Some(title), None) => poll(timeout, || {
            Ok(snapshot::windows(&desktop)?.iter().any(|w| {
                w.title.to_lowercase().contains(&title.to_lowercase())
                    && args
                        .get("app")
                        .is_none_or(|a| w.app.to_lowercase().contains(&a.to_lowercase()))
            }))
        })?,
        (None, Some(text)) => poll(timeout, || {
            let Ok(window) = snapshot::choose(snapshot::windows(&desktop)?, args.get("app"), None)
            else {
                return Ok(false);
            };
            let options = Options {
                bounds: false,
                all: true,
                find: None,
                save: false,
            };
            let data = snapshot::take(&desktop, &window, &options)?;
            Ok(data["tree"]
                .to_string()
                .to_lowercase()
                .contains(&text.to_lowercase()))
        })?,
        _ => {
            return Err(Failure::refused(
                Code::InvalidArgs,
                "wait needs one of --window or --text",
            ));
        }
    };
    if !found {
        return Err(Failure::refused(
            Code::Timeout,
            format!("nothing appeared within {} ms", timeout.as_millis()),
        ));
    }
    Ok(json!({"found": true, "after_ms": started.elapsed().as_millis()}))
}

fn main() -> ExitCode {
    let mut raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || raw[0] == "--help" || raw[0] == "-h" {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let command = raw.remove(0);
    if command == "vnc" {
        return vnc();
    }
    let result = Args::parse(raw).and_then(|args| run(&command, &args));
    match result {
        Ok(data) => {
            println!("{}", envelope::ok(&command, data));
            ExitCode::SUCCESS
        }
        Err(failure) => {
            println!("{}", envelope::error(&command, &failure));
            ExitCode::from(if failure.code == Code::InvalidArgs {
                2
            } else {
                1
            })
        }
    }
}

/// `vnc`: the live view's end on the machine. Copies stdin to the session's
/// VNC socket and the socket to stdout, unbuffered, until either side ends.
/// stdout carries only the desktop's bytes, so a failure goes to stderr as
/// the usual JSON object.
fn vnc() -> ExitCode {
    use std::os::fd::AsFd;
    let fail = |failure: Failure| {
        eprintln!("{}", envelope::error("vnc", &failure));
        ExitCode::from(1)
    };
    let session = match session::require() {
        Ok(session) => session,
        Err(failure) => return fail(failure),
    };
    let socket = match std::os::unix::net::UnixStream::connect(&session.vnc_socket) {
        Ok(socket) => socket,
        Err(e) => {
            return fail(Failure::refused(
                Code::NoSession,
                format!("the desktop's VNC socket: {e}"),
            ));
        }
    };
    let raw = |fd: std::io::Result<std::os::fd::OwnedFd>| fd.map(std::fs::File::from);
    let (Ok(mut input), Ok(mut output)) = (
        raw(std::io::stdin().as_fd().try_clone_to_owned()),
        raw(std::io::stdout().as_fd().try_clone_to_owned()),
    ) else {
        return fail(Failure::refused(
            Code::Internal,
            "cannot use stdin or stdout",
        ));
    };
    let Ok(mut up) = socket.try_clone() else {
        return fail(Failure::refused(
            Code::Internal,
            "cannot share the VNC socket",
        ));
    };
    std::thread::spawn(move || {
        pump(&mut input, &mut up);
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    let mut down = socket;
    pump(&mut down, &mut output);
    ExitCode::SUCCESS
}

/// Copies until the reader ends, with plain reads and writes. `io::copy`
/// would use `splice` between a pipe and the socket, and reading the VNC
/// socket that way delivered nothing: the view's first bytes never arrived.
fn pump(from: &mut impl std::io::Read, to: &mut impl std::io::Write) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}
