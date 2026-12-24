//! Drawing a page in headless Chromium.
//!
//! Chromium loads the page from a file, runs its scripts under virtual time
//! (timers fire as fast as they can, up to a budget, so a d3 transition
//! finishes without waiting for it), and prints the DOM they left. A script
//! Hearth appends to the page writes the content's height on `<html>` as
//! `data-hearth-height`, on load and on every tick until the budget ends;
//! the last value is the height.
//!
//! Nothing here limits the network: the unit that runs this does
//! (`deploy/systemd/hearth-render@.service`).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{Drawn, MAX_DOM_BYTES, Reply, Request, Scheme};

/// Appended to every page: measures the content, not the window (the
/// root's scrollHeight is never less than the window).
const MEASURE: &str = r#"<script>(function () {
  function measure() {
    var d = document.documentElement, b = document.body;
    var h = Math.ceil(Math.max(d.getBoundingClientRect().height, b ? b.scrollHeight : 0));
    d.setAttribute("data-hearth-height", String(h));
  }
  addEventListener("load", function () { measure(); setInterval(measure, 250); });
  measure();
})();</script>"#;

/// The window's height while drawing. Taller pages are measured in full;
/// the frame shows at most the control plane's MAX_HEIGHT.
const WINDOW_HEIGHT: u32 = 2000;

/// How much of Chromium's stderr an error quotes.
const STDERR_TAIL: usize = 2000;

/// How to run Chromium.
#[derive(Debug, Clone)]
pub struct Chromium {
    /// Executable used to launch Chromium.
    pub program: PathBuf,
    /// Virtual time the page's scripts get.
    pub budget: Duration,
    /// Real time one scheme may take before Chromium is stopped.
    pub timeout: Duration,
    /// Run without Chromium's own sandbox. Only where it cannot start (no
    /// user namespaces for the unit's user); the unit is then the only
    /// boundary around the page's process.
    pub no_sandbox: bool,
}

impl Chromium {
    /// From the environment the unit sets: `HEARTH_RENDER_CHROMIUM` (the
    /// program, default `chromium`) and `HEARTH_RENDER_NO_SANDBOX=1`.
    pub fn from_env() -> Self {
        Self {
            program: std::env::var_os("HEARTH_RENDER_CHROMIUM")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("chromium")),
            budget: Duration::from_secs(5),
            timeout: Duration::from_secs(20),
            no_sandbox: std::env::var("HEARTH_RENDER_NO_SANDBOX").as_deref() == Ok("1"),
        }
    }
}

/// Draw `page` in each scheme it asks for. `work` is an empty directory
/// this call may fill (the unit's private /tmp).
pub fn draw(chromium: &Chromium, page: &Request, work: &Path) -> Reply {
    let mut drawn = Vec::new();
    for &scheme in page.schemes() {
        match draw_one(chromium, page, scheme, work) {
            Ok(d) => drawn.push(d),
            Err(e) => return Reply::Error(e),
        }
    }
    Reply::Drawn(drawn)
}

fn draw_one(
    chromium: &Chromium,
    page: &Request,
    scheme: Scheme,
    work: &Path,
) -> Result<Drawn, String> {
    let dir = work.join(match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    });
    fs::create_dir_all(dir.join("profile"))
        .map_err(|e| format!("could not prepare a profile: {e}"))?;
    let file = dir.join("page.html");
    fs::write(&file, format!("{}{MEASURE}", page.html()))
        .map_err(|e| format!("could not write the page: {e}"))?;

    let mut cmd = Command::new(&chromium.program);
    cmd.args(args(
        chromium,
        page.width(),
        scheme,
        &dir.join("profile"),
        &file,
    ))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    // Its own process group, so a timeout stops its helpers too.
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start Chromium: {e}"))?;

    let (tx, rx) = mpsc::channel();
    let mut out = child.stdout.take().expect("piped");
    let out_tx = tx.clone();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let read = out
            .by_ref()
            .take(MAX_DOM_BYTES as u64 + 1)
            .read_to_end(&mut buf);
        let _ = out_tx.send(Stream::Out(read.map(|_| buf)));
    });
    let mut err = child.stderr.take().expect("piped");
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf);
        let _ = tx.send(Stream::Err(buf));
    });

    let deadline = Instant::now() + chromium.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                stop_group(child.id());
                let _ = child.wait();
                return Err(format!(
                    "drawing took longer than {}s",
                    chromium.timeout.as_secs()
                ));
            }
            Err(e) => return Err(format!("could not wait for Chromium: {e}")),
        }
    };

    // Helpers that outlive Chromium may still hold its output open; give
    // them until the deadline, then stop them.
    let (mut dom, mut stderr) = (None, None);
    while dom.is_none() || stderr.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Stream::Out(r)) => {
                dom = Some(r.map_err(|e| format!("could not read Chromium's output: {e}"))?)
            }
            Ok(Stream::Err(b)) => stderr = Some(b),
            Err(_) => {
                stop_group(child.id());
                break;
            }
        }
    }
    let stderr = stderr.unwrap_or_default();
    if !status.success() {
        return Err(format!("Chromium failed ({status}): {}", tail(&stderr)));
    }
    let dom = dom.ok_or("Chromium's output did not end")?;
    if dom.len() > MAX_DOM_BYTES {
        return Err(format!(
            "the drawn page is larger than {MAX_DOM_BYTES} bytes"
        ));
    }
    let dom = String::from_utf8(dom).map_err(|_| "Chromium's output is not UTF-8")?;
    let height =
        height(&dom).ok_or_else(|| format!("the page reported no height: {}", tail(&stderr)))?;
    Ok(Drawn {
        scheme,
        dom,
        height,
    })
}

enum Stream {
    Out(std::io::Result<Vec<u8>>),
    Err(Vec<u8>),
}

/// Chromium's command line for one scheme.
fn args(
    chromium: &Chromium,
    width: u32,
    scheme: Scheme,
    profile: &Path,
    file: &Path,
) -> Vec<String> {
    let mut a = vec![
        "--headless".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-gpu".to_owned(),
        "--disable-extensions".to_owned(),
        "--disable-background-networking".to_owned(),
        "--disable-component-update".to_owned(),
        "--disable-sync".to_owned(),
        "--no-pings".to_owned(),
        "--mute-audio".to_owned(),
        "--hide-scrollbars".to_owned(),
        format!("--user-data-dir={}", profile.display()),
        format!("--window-size={width},{WINDOW_HEIGHT}"),
        format!("--virtual-time-budget={}", chromium.budget.as_millis()),
    ];
    // What `prefers-color-scheme` answers (Blink's PreferredColorScheme:
    // 0 dark, 1 light). `--force-dark-mode` does not set it in headless
    // Chromium 156 (checked in fcnest, docs/verification/render-egress-2026-10-28).
    a.push(match scheme {
        Scheme::Dark => "--blink-settings=preferredColorScheme=0".to_owned(),
        Scheme::Light => "--blink-settings=preferredColorScheme=1".to_owned(),
    });
    if chromium.no_sandbox {
        a.push("--no-sandbox".to_owned());
    }
    a.push("--dump-dom".to_owned());
    a.push(format!("file://{}", file.display()));
    a
}

/// The height the page wrote on its root element.
fn height(dom: &str) -> Option<u32> {
    let start = dom.find("<html")?;
    let tag = &dom[start..start + dom[start..].find('>')?];
    let at = tag.find("data-hearth-height=\"")? + "data-hearth-height=\"".len();
    let digits = &tag[at..at + tag[at..].find('"')?];
    digits.parse().ok()
}

/// Stops the process group `pid` leads. Without the `--`, the `kill` of
/// procps-ng 4.0.2 (Debian 12) reads `-12345` as the options `-1`, `-2`, and
/// signals every process this account may signal.
fn stop_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .status();
}

fn tail(stderr: &[u8]) -> String {
    let s = String::from_utf8_lossy(stderr);
    let s = s.trim();
    let cut = s.len().saturating_sub(STDERR_TAIL);
    let cut = (cut..s.len())
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(s.len());
    s[cut..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::height;

    #[test]
    fn the_height_is_read_from_the_root_element_only() {
        assert_eq!(
            height(r#"<html lang="en" data-hearth-height="412"><head></head>"#),
            Some(412)
        );
        assert_eq!(height(r#"<html><body data-hearth-height="9">"#), None);
        assert_eq!(height(r#"<html data-hearth-height="tall">"#), None);
    }
}
