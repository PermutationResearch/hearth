//! `{"op":"egress_log"}`: hearth-egress's request log, read on the host for the
//! control plane to ingest (docs/plans/guest-egress.md, PR 2c).
//!
//! The log is one file per UTC day in hearth-egress's state directory. A
//! request names a file and a byte offset; the reply carries complete lines
//! from there, each with its own offset, up to [`MAX_CHUNK`] bytes. The file
//! named in a request is only ever matched against the directory's listing, so
//! a request cannot read anything else. Nothing here writes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::Host;
use crate::Result;
use crate::sys::Sys;

/// The most raw log bytes one reply carries.
pub const MAX_CHUNK: usize = 64 * 1024;
const PREFIX: &str = "egress-";
const SUFFIX: &str = ".jsonl";

/// One complete log line and the byte offset it starts at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub offset: u64,
    pub text: String,
}

/// What one read of the log found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EgressLog {
    /// False on a host without the egress config: nothing else is set.
    pub enabled: bool,
    /// The file read; `None` when the log has no file yet.
    pub file: Option<String>,
    /// SHA-256 of the file's first complete line, which never changes once
    /// written. A file recreated under the same name has a different one.
    pub identity: Option<String>,
    /// Where the next read of this file starts.
    pub next: u64,
    pub lines: Vec<Line>,
    /// The next day's file, when this one has been read to its end.
    pub next_file: Option<String>,
    /// Whether more can be read right now: this file was cut at the limit, or
    /// a newer one follows.
    pub more: bool,
    /// Each slot's machine name now. The log names slots; only the host knows
    /// whose they are.
    pub slots: BTreeMap<u16, String>,
}

/// The day files in `dir`, oldest first. A link or anything not named like a
/// day file is not one.
fn day_files(dir: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with(PREFIX) && name.ends_with(SUFFIX) && entry.file_type()?.is_file() {
            files.push(name);
        }
    }
    // The names sort by date.
    files.sort();
    Ok(files)
}

/// The SHA-256 of `path`'s first complete line; `None` before there is one.
fn identity(path: &Path) -> Result<Option<String>> {
    let mut head = Vec::with_capacity(MAX_CHUNK);
    fs::File::open(path)?
        .take(MAX_CHUNK as u64)
        .read_to_end(&mut head)?;
    let Some(end) = head.iter().position(|byte| *byte == b'\n') else {
        return Ok(None);
    };
    let digest = Sha256::digest(&head[..=end]);
    Ok(Some(digest.iter().map(|b| format!("{b:02x}")).collect()))
}

/// Reads complete lines from `dir`, starting at `from` in `file`. An unnamed or
/// vanished file means the oldest one, from its start; so does an offset past
/// the end of the file, which can only mean it was recreated shorter.
pub fn read_log(dir: &Path, file: Option<&str>, from: u64) -> Result<EgressLog> {
    let files = day_files(dir)?;
    let index = file.and_then(|wanted| files.iter().position(|name| name == wanted));
    let (position, mut from) = match index {
        Some(position) => (position, from),
        None => (0, 0),
    };
    let Some(name) = files.get(position) else {
        return Ok(EgressLog {
            enabled: true,
            ..EgressLog::default()
        });
    };
    let path = dir.join(name);
    let mut handle = fs::File::open(&path)?;
    let length = handle.metadata()?.len();
    if from > length {
        from = 0;
    }
    handle.seek(SeekFrom::Start(from))?;
    let mut chunk = Vec::with_capacity(MAX_CHUNK.min(length.saturating_sub(from) as usize));
    handle.take(MAX_CHUNK as u64).read_to_end(&mut chunk)?;
    // A partial line at the end is left for the next read.
    let complete = chunk
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    let mut lines = Vec::new();
    let mut offset = from;
    for raw in chunk[..complete].split_inclusive(|byte| *byte == b'\n') {
        lines.push(Line {
            offset,
            text: String::from_utf8_lossy(raw).trim_end().to_owned(),
        });
        offset += raw.len() as u64;
    }
    let next = from + complete as u64;
    let next_file = (next == length)
        .then(|| files.get(position + 1).cloned())
        .flatten();
    Ok(EgressLog {
        enabled: true,
        file: Some(name.clone()),
        identity: identity(&path)?,
        next,
        lines,
        more: next_file.is_some() || (chunk.len() == MAX_CHUNK && complete > 0),
        next_file,
        slots: BTreeMap::new(),
    })
}

impl<S: Sys> Host<S> {
    /// One read of the request log, with each slot's machine.
    pub fn egress_log(&self, file: Option<&str>, from: u64) -> Result<EgressLog> {
        let Some(dir) = &self.egress_log else {
            return Ok(EgressLog::default());
        };
        let mut log = read_log(dir, file, from)?;
        log.slots = self
            .list()?
            .into_iter()
            .map(|machine| (machine.slot.get(), machine.name))
            .collect();
        Ok(log)
    }
}
