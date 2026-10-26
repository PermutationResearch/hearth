//! Independent, bounded validation of coordinates in ordinary Git unified diffs.
use super::{Anchor, Side};
use crate::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The snapshot producer captures at most 200,000 diff bytes.
const MAX_DIFF_BYTES: usize = 200_000;
/// A review selection stays small enough to show and compose as one comment.
const MAX_SELECTION_LINES: u32 = 100;
const MAX_QUOTE_BYTES: usize = 16_000;

/// SHA256 of canonical serde JSON of the currently visible payload.
pub fn source_sha256(payload: &Value) -> Result<String> {
    Ok(Sha256::digest(serde_json::to_vec(payload)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Prove a quote exists at these exact captured coordinates and current source hash.
///
/// Quotes join the selected line contents with `\n`, without a final delimiter.
/// Unsupported, binary, quoted paths, partial hunks and absent coordinates are
/// unplaceable. This function never consults a checkout or remaps an anchor.
pub fn validate_anchor(payload: &Value, anchor: &Anchor) -> Result<()> {
    if anchor.snapshot_seq <= 0
        || anchor.line_start == 0
        || anchor.line_end < anchor.line_start
        || anchor.line_end - anchor.line_start >= MAX_SELECTION_LINES
        || anchor.quote.len() > MAX_QUOTE_BYTES
        || !plain_path(&anchor.path)
    {
        return Err(Error::Invalid(
            "invalid review anchor coordinates or path".into(),
        ));
    }
    if source_sha256(payload)? != anchor.snapshot_sha256 {
        return Err(Error::Conflict(
            "review source hash changed or is unavailable".into(),
        ));
    }
    let diff = payload["diff"]
        .as_str()
        .filter(|d| d.len() <= MAX_DIFF_BYTES)
        .filter(|_| payload["repo"] == true)
        .ok_or_else(|| Error::Invalid("review source has no captured unified diff".into()))?;
    let lines: Vec<&str> = diff.split_terminator('\n').collect();
    let mut selected = None;
    let mut i = 0;
    while i < lines.len() {
        if !lines[i].starts_with("diff --git ") {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < lines.len() && !lines[i].starts_with("diff --git ") {
            i += 1;
        }
        if let Some((path, coordinates)) = file_lines(&lines[start..i], anchor.side)
            && path == anchor.path
            && selected.replace(coordinates).is_some()
        {
            return Err(Error::Invalid("review path appears more than once".into()));
        }
    }
    let coordinates = selected
        .ok_or_else(|| Error::Invalid("review path or diff format is unplaceable".into()))?;
    let mut quote = Vec::new();
    for line in anchor.line_start..=anchor.line_end {
        quote.push(*coordinates.get(&line).ok_or_else(|| {
            Error::Invalid("review coordinate is not visible in the captured diff".into())
        })?);
    }
    if quote.join("\n") != anchor.quote {
        return Err(Error::Invalid(
            "review quote does not match the captured coordinates".into(),
        ));
    }
    Ok(())
}

fn plain_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.starts_with('/')
        && !path.chars().any(char::is_control)
        && !path.contains('"')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

fn diff_path<'a>(header: &'a str, prefix: &str) -> Option<&'a str> {
    let path = header.strip_prefix(prefix)?;
    let path = path.strip_suffix('\t').unwrap_or(path);
    if path == "/dev/null" {
        return None;
    }
    let path = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))?;
    plain_path(path).then_some(path)
}

fn range(text: &str, prefix: char) -> Option<(u32, u32)> {
    let text = text.strip_prefix(prefix)?;
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let start: u32 = start.parse().ok()?;
    let count: u32 = count.parse().ok()?;
    (count <= 200_000 && start.checked_add(count).is_some() && (start > 0 || count == 0))
        .then_some((start, count))
}

fn file_lines<'a>(lines: &[&'a str], side: Side) -> Option<(&'a str, BTreeMap<u32, &'a str>)> {
    let hunk_start = lines.iter().position(|l| l.starts_with("@@ "))?;
    let before = lines[..hunk_start].iter().find(|l| l.starts_with("--- "))?;
    let after = lines[..hunk_start].iter().find(|l| l.starts_with("+++ "))?;
    let path = match side {
        Side::Before => diff_path(before, "--- "),
        Side::After => diff_path(after, "+++ "),
    }?;
    let mut captured = BTreeMap::new();
    let mut i = hunk_start;
    while i < lines.len() {
        let header = lines[i].strip_prefix("@@ ")?;
        let (ranges, _) = header.split_once(" @@")?;
        let mut ranges = ranges.split(' ');
        let (mut old, mut old_left) = range(ranges.next()?, '-')?;
        let (mut new, mut new_left) = range(ranges.next()?, '+')?;
        if ranges.next().is_some() {
            return None;
        }
        i += 1;
        while old_left > 0 || new_left > 0 {
            let line = *lines.get(i)?;
            i += 1;
            if line == "\\ No newline at end of file" {
                continue;
            }
            let (prefix, text) = line.split_at_checked(1)?;
            let coordinate = match prefix {
                " " if old_left > 0 && new_left > 0 => {
                    old_left -= 1;
                    new_left -= 1;
                    let n = match side {
                        Side::Before => old,
                        Side::After => new,
                    };
                    old += 1;
                    new += 1;
                    Some(n)
                }
                "-" if old_left > 0 => {
                    old_left -= 1;
                    let n = old;
                    old += 1;
                    (side == Side::Before).then_some(n)
                }
                "+" if new_left > 0 => {
                    new_left -= 1;
                    let n = new;
                    new += 1;
                    (side == Side::After).then_some(n)
                }
                _ => return None,
            };
            if let Some(n) = coordinate
                && captured.insert(n, text).is_some()
            {
                return None;
            }
        }
        if lines.get(i) == Some(&"\\ No newline at end of file") {
            i += 1;
        }
    }
    Some((path, captured))
}
