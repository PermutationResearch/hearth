//! One line per request, appended to a file the control plane ingests.
//!
//! The host has no database path and does not get one: a day's file is
//! `<state_dir>/egress-YYYY-MM-DD.jsonl`, mode 0600, appended once per request
//! and never rewritten. Seven days are kept; an older file is removed when the
//! process starts, which is the only moment no writer exists.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::AsyncWriteExt;

/// Day files kept. Older files are removed at start.
const KEEP_DAYS: usize = 7;

/// The file prefix and suffix, so pruning only ever touches our own files.
const PREFIX: &str = "egress-";
const SUFFIX: &str = ".jsonl";

/// One request, as the control plane stores it.
#[derive(Debug, Serialize)]
pub struct Entry<'a> {
    /// UTC, RFC 3339 with milliseconds.
    pub at: String,
    /// The machine's slot, from the listener the request arrived on.
    pub slot: u16,
    /// `CONNECT` or the method of a plain HTTP request.
    pub method: &'a str,
    pub host: &'a str,
    pub port: u16,
    /// The origin's status, or 200 for an established CONNECT tunnel, or the
    /// status the proxy itself sent.
    pub status: u16,
    /// Bytes sent towards the origin.
    pub up: u64,
    /// Bytes received from it.
    pub down: u64,
    pub ms: u64,
    /// Why it was refused; absent on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied: Option<&'static str>,
}

/// One DNS query, in the same file as the proxy's rows. `kind` tells the two
/// apart at ingest.
#[derive(Debug, Serialize)]
pub struct DnsEntry<'a> {
    /// UTC, RFC 3339 with milliseconds.
    pub at: String,
    /// Always `dns`.
    pub kind: &'static str,
    pub slot: u16,
    /// `udp` or `tcp`.
    pub transport: &'static str,
    /// The first question's name, lower-cased, as the guest asked it.
    pub name: &'a str,
    /// The upstream's response code (0 is an answer, 3 a name that does not
    /// exist), or the code the forwarder answered with itself.
    pub status: u8,
    pub ms: u64,
    /// Why the forwarder refused or failed it; absent when upstream answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied: Option<&'static str>,
}

/// The writer. Cheap to clone through `Arc`; holds only the directory.
#[derive(Debug, Clone)]
pub struct Ledger {
    dir: PathBuf,
    /// The last UTC day written, so pruning runs once per day rather than on
    /// every line.
    day: Arc<Mutex<Option<String>>>,
}

impl Ledger {
    /// Creates the directory if needed and prunes files older than
    /// [`KEEP_DAYS`].
    ///
    /// # Errors
    /// Returns an I/O error when the directory cannot be created or read.
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The log names every host the machine reached; it is not public.
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let ledger = Self {
            dir,
            day: Arc::new(Mutex::new(None)),
        };
        ledger.prune()?;
        Ok(ledger)
    }

    /// The directory this ledger writes to.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path a given UTC day is written to, for the ingest cursor and for
    /// tests.
    #[must_use]
    pub fn path_for(&self, day: &str) -> PathBuf {
        self.dir.join(format!("{PREFIX}{day}{SUFFIX}"))
    }

    /// Appends one line. Opening per line is what makes midnight rotation and
    /// a crash harmless: there is no buffered state to lose.
    ///
    /// # Errors
    /// Returns an I/O error when the file cannot be opened or written. The
    /// caller logs and carries on; a request is never refused because the log
    /// failed.
    pub async fn append(&self, entry: &Entry<'_>) -> io::Result<()> {
        self.write(&entry.at, entry).await
    }

    /// Appends one DNS line; see [`Ledger::append`].
    ///
    /// # Errors
    /// As [`Ledger::append`].
    pub async fn append_dns(&self, entry: &DnsEntry<'_>) -> io::Result<()> {
        self.write(&entry.at, entry).await
    }

    async fn write(&self, at: &str, entry: &impl Serialize) -> io::Result<()> {
        let day = at
            .get(..10)
            .ok_or_else(|| io::Error::other("timestamp is shorter than a date"))?;
        let mut line = serde_json::to_vec(entry).map_err(io::Error::other)?;
        line.push(b'\n');
        let mut options = tokio::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(self.path_for(day)).await?;
        file.write_all(&line).await?;
        file.flush().await?;
        // A unit that stays up for a month writes thirty files; the
        // start-of-process prune would never see them. Prune on the first
        // line of each new day, off the async worker because `read_dir` blocks.
        let rolled = {
            let mut last = self.day.lock().expect("egress ledger day");
            if last.as_deref() == Some(day) {
                false
            } else {
                *last = Some(day.to_owned());
                true
            }
        };
        if rolled {
            let dir = self.dir.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(err) = prune_dir(&dir) {
                    eprintln!("hearth-egress: cannot prune the request log: {err}");
                }
            })
            .await
            .map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// Removes day files beyond the newest [`KEEP_DAYS`].
    fn prune(&self) -> io::Result<()> {
        prune_dir(&self.dir)
    }
}

/// Removes day files beyond the newest [`KEEP_DAYS`] in `dir`.
///
/// Only files carrying this ledger's prefix and suffix are considered, so a
/// neighbour in the directory is never touched.
fn prune_dir(dir: &Path) -> io::Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(SUFFIX))
        })
        .collect();
    if files.len() <= KEEP_DAYS {
        return Ok(());
    }
    // The names sort by date, so the oldest are the first.
    files.sort();
    let outdated = files.len() - KEEP_DAYS;
    for path in files.into_iter().take(outdated) {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// The UTC day and RFC 3339 timestamp a request was logged at, from one clock
/// read so the two cannot disagree across midnight.
#[must_use]
pub fn now_stamp() -> String {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
    let millis = since.subsec_millis();
    let Ok(timestamp) = jiff::Timestamp::from_second(seconds) else {
        return "1970-01-01T00:00:00.000Z".to_owned();
    };
    format!("{}.{millis:03}Z", timestamp.strftime("%Y-%m-%dT%H:%M:%S"))
}

impl fmt::Display for Entry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}:{} {} {}B up {}B down {}ms",
            self.method, self.host, self.port, self.status, self.up, self.down, self.ms
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Denied;

    fn entry<'a>(host: &'a str, denied: Option<Denied>) -> Entry<'a> {
        Entry {
            at: now_stamp(),
            slot: 7,
            method: "CONNECT",
            host,
            port: 443,
            status: if denied.is_some() { 403 } else { 200 },
            up: 10,
            down: 20,
            ms: 3,
            denied: denied.map(Denied::as_str),
        }
    }

    #[test]
    fn the_stamp_is_a_utc_second_with_milliseconds() {
        let stamp = now_stamp();
        assert_eq!(stamp.len(), 24, "{stamp}");
        assert!(stamp.ends_with('Z'), "{stamp}");
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[10..11], "T");
    }

    #[tokio::test]
    async fn each_request_is_one_line() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ledger = Ledger::open(&dir).expect("ledger");
        ledger
            .append(&entry("crates.io", None))
            .await
            .expect("append");
        ledger
            .append(&entry("example.com", Some(Denied::Allowlist)))
            .await
            .expect("append");

        let stamp = now_stamp();
        let text = std::fs::read_to_string(ledger.path_for(&stamp[..10])).expect("read");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).expect("json");
        assert_eq!(first["host"], "crates.io");
        assert_eq!(first["slot"], 7);
        assert!(first.get("denied").is_none());
        let second: serde_json::Value = serde_json::from_str(lines[1]).expect("json");
        assert_eq!(second["denied"], "allowlist");
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn only_the_newest_days_are_kept() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        for day in 1..=9 {
            std::fs::write(dir.join(format!("egress-2026-01-0{day}.jsonl")), b"{}\n")
                .expect("seed");
        }
        std::fs::write(dir.join("notes.txt"), b"keep me").expect("seed other");

        let ledger = Ledger::open(&dir).expect("ledger");
        let mut remaining: Vec<String> = std::fs::read_dir(ledger.dir())
            .expect("read")
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        remaining.sort();
        assert_eq!(remaining.len(), KEEP_DAYS + 1, "{remaining:?}");
        assert!(remaining.contains(&"notes.txt".to_owned()));
        assert!(!remaining.contains(&"egress-2026-01-01.jsonl".to_owned()));
        assert!(!remaining.contains(&"egress-2026-01-02.jsonl".to_owned()));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
