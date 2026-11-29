//! Hashline anchors (docs/plans/hashline-edits.md): `read_file` shows each
//! line as `N:hash text`, and the anchor form of `edit_file` names the lines
//! it replaces by those anchors. An edit lands only if every named line still
//! has the hash the agent read; otherwise nothing is written and the current
//! lines come back.
//!
//! Pure text in, text out: the tools in `hearth-control` (`tools.rs`) do the
//! reading and the locked write.

use std::fmt;
use std::num::NonZeroUsize;
use std::str::FromStr;

use sha2::{Digest, Sha256};

/// Hex characters of a line's hash (the first 3 bytes of its SHA-256).
pub const HASH_HEX: usize = 6;
/// The most lines one anchored edit may replace; bigger rewrites use
/// `write_file`.
pub const MAX_ANCHORS: usize = 200;
/// Lines shown above and below the requested range when an edit refuses.
const STALE_CONTEXT: usize = 5;
/// Lines shown above and below the edited region after an edit.
const EDITED_CONTEXT: usize = 2;
/// Characters kept free for the gap line when a read is cut.
const GAP_RESERVE: usize = 80;
/// Shown after the last line of a file that does not end with `\n`. It does
/// not start with a digit, so it can't be mistaken for an anchor.
pub const NO_FINAL_NEWLINE: &str = "[no newline at end of file]";

/// The hash of one line: the first 3 bytes of the SHA-256 of its bytes,
/// without the `\n` (a `\r` before it is part of the line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineHash([u8; 3]);

impl LineHash {
    pub fn of(line: &str) -> Self {
        let digest = Sha256::digest(line.as_bytes());
        Self([digest[0], digest[1], digest[2]])
    }
}

impl fmt::Display for LineHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a:02x}{b:02x}{c:02x}")
    }
}

/// One `N:hash` anchor, as `read_file` shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub line: NonZeroUsize,
    pub hash: LineHash,
}

impl FromStr for Anchor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("`{s}` is not an anchor; copy `N:hash` from read_file");
        let (line, hash) = s.split_once(':').ok_or_else(bad)?;
        if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let line: NonZeroUsize = line.parse().map_err(|_| bad())?;
        if hash.len() != HASH_HEX
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad());
        }
        let byte = |i: usize| u8::from_str_radix(&hash[i..i + 2], 16).map_err(|_| bad());
        Ok(Self {
            line,
            hash: LineHash([byte(0)?, byte(2)?, byte(4)?]),
        })
    }
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.hash)
    }
}

/// The lines an anchored edit replaces: one or more anchors for consecutive
/// lines, in order, at most [`MAX_ANCHORS`]. Only [`AnchorRange::new`] makes
/// one, so [`apply`] never sees a gap or a reversed list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorRange {
    first: NonZeroUsize,
    hashes: Vec<LineHash>,
}

impl AnchorRange {
    pub fn new(anchors: &[Anchor]) -> Result<Self, String> {
        let Some(first) = anchors.first() else {
            return Err("`anchors` is empty; list the anchor of every line to replace".into());
        };
        if anchors.len() > MAX_ANCHORS {
            return Err(format!(
                "`anchors` lists {} lines; an edit replaces at most {MAX_ANCHORS}, so use write_file for a bigger rewrite",
                anchors.len()
            ));
        }
        for pair in anchors.windows(2) {
            if pair[1].line.get() != pair[0].line.get() + 1 {
                return Err(format!(
                    "`anchors` must be consecutive lines in order, but {} follows {}",
                    pair[1], pair[0]
                ));
            }
        }
        Ok(Self {
            first: first.line,
            hashes: anchors.iter().map(|a| a.hash).collect(),
        })
    }

    fn last(&self) -> usize {
        self.first.get() + self.hashes.len() - 1
    }
}

/// A file split into lines, each without its `\n`.
struct Lines<'a> {
    text: &'a str,
    /// Byte offset where each line starts.
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = Vec::new();
        if !text.is_empty() {
            starts.push(0);
            starts.extend(
                text.match_indices('\n')
                    .map(|(i, _)| i + 1)
                    .filter(|&i| i < text.len()),
            );
        }
        Self { text, starts }
    }

    fn len(&self) -> usize {
        self.starts.len()
    }

    fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// Line `n` (from 1), without its `\n`.
    fn get(&self, n: usize) -> &'a str {
        let start = self.starts[n - 1];
        let end = self.end(n);
        let line = &self.text[start..end];
        line.strip_suffix('\n').unwrap_or(line)
    }

    /// Byte offset just past line `n`, its `\n` included.
    fn end(&self, n: usize) -> usize {
        self.starts.get(n).copied().unwrap_or(self.text.len())
    }

    fn ends_with_newline(&self) -> bool {
        self.text.ends_with('\n')
    }

    /// Line `n` as `read_file` shows it.
    fn anchored(&self, n: usize) -> String {
        let line = self.get(n);
        let hash = LineHash::of(line);
        if line.is_empty() {
            format!("{n}:{hash}")
        } else {
            format!("{n}:{hash} {line}")
        }
    }

    /// Lines `from..=to` as `read_file` shows them, with the missing-newline
    /// note after the file's last line.
    fn anchored_range(&self, from: usize, to: usize) -> Vec<String> {
        let mut out: Vec<String> = (from..=to).map(|n| self.anchored(n)).collect();
        if to == self.len() && !self.ends_with_newline() && to >= from {
            out.push(NO_FINAL_NEWLINE.to_owned());
        }
        out
    }
}

/// Which lines `read_file` should show, as its arguments give them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineRange {
    pub start: Option<NonZeroUsize>,
    pub end: Option<NonZeroUsize>,
}

/// `text` as `read_file` returns it: every line anchored, kept to `cap`
/// characters by cutting whole lines from the middle. The gap names the lines
/// it cut so they can be read with `start_line` / `end_line`.
pub fn render(text: &str, range: LineRange, cap: usize) -> Result<String, String> {
    let lines = Lines::new(text);
    if lines.is_empty() {
        return Ok("[empty file]".to_owned());
    }
    let from = range.start.map_or(1, NonZeroUsize::get);
    let to = range
        .end
        .map_or(lines.len(), NonZeroUsize::get)
        .min(lines.len());
    if from > lines.len() {
        return Err(format!(
            "start_line {from} is past the end of the file, which has {} lines",
            lines.len()
        ));
    }
    if from > to {
        return Err(format!("start_line {from} is after end_line {to}"));
    }
    let shown = lines.anchored_range(from, to);
    let total: usize = shown.iter().map(|l| l.chars().count() + 1).sum();
    if total <= cap {
        return Ok(shown.join("\n"));
    }
    // Keep whole lines from each end, half the cap each (less room for the
    // gap line, so the whole result stays within `cap`), and name the gap.
    let half = cap.saturating_sub(GAP_RESERVE) / 2;
    let mut head = 0;
    let mut used = 0;
    for line in &shown {
        let cost = line.chars().count() + 1;
        if used + cost > half {
            break;
        }
        used += cost;
        head += 1;
    }
    let mut tail = 0;
    used = 0;
    for line in shown[head..].iter().rev() {
        let cost = line.chars().count() + 1;
        if used + cost > half {
            break;
        }
        used += cost;
        tail += 1;
    }
    // Lines in `shown` map to file lines from `from`; the note (if any) is
    // last and is never the first line cut.
    let cut_from = from + head;
    let cut_to = (from + shown.len() - tail - 1).min(to);
    let mut out: Vec<&str> = shown[..head].iter().map(String::as_str).collect();
    let gap = format!("[lines {cut_from}–{cut_to} cut; read them with start_line/end_line]");
    out.push(&gap);
    out.extend(shown[shown.len() - tail..].iter().map(String::as_str));
    Ok(out.join("\n"))
}

/// An anchored edit that landed: the new file text, and the edited region
/// with a little context, anchored, so the agent can chain edits nearby.
#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub region: String,
}

/// Why an anchored edit refused: what to tell the agent, with the current
/// lines around the range anchored. Nothing was changed.
#[derive(Debug, PartialEq, Eq)]
pub struct Stale(pub String);

/// Replace the lines `range` names with `new`, if every one of them still has
/// its anchor's hash. An empty `new` deletes the lines. If the last replaced
/// line ended with `\n` and `new` doesn't, one is added, so an edit can't
/// join two lines.
pub fn apply(text: &str, range: &AnchorRange, new: &str) -> Result<Applied, Stale> {
    let lines = Lines::new(text);
    let first = range.first.get();
    let last = range.last();
    let window = |why: String| {
        let shown = if lines.is_empty() {
            "[empty file]".to_owned()
        } else {
            let from = first.saturating_sub(STALE_CONTEXT).clamp(1, lines.len());
            let to = (last + STALE_CONTEXT).min(lines.len());
            lines.anchored_range(from, to).join("\n")
        };
        Stale(format!(
            "{why}; nothing was written. The file has {} lines. Current lines:\n{shown}",
            lines.len()
        ))
    };
    if last > lines.len() {
        return Err(window(format!("line {last} is past the end of the file")));
    }
    for (offset, expected) in range.hashes.iter().enumerate() {
        let n = first + offset;
        let now = LineHash::of(lines.get(n));
        if now != *expected {
            return Err(window(format!(
                "line {n} changed since it was read (anchor {n}:{expected}, now {n}:{now})"
            )));
        }
    }
    let start = lines.starts[first - 1];
    let end = lines.end(last);
    let had_newline = text[..end].ends_with('\n');
    let mut replacement = new.to_owned();
    if !replacement.is_empty() && had_newline && !replacement.ends_with('\n') {
        replacement.push('\n');
    }
    let mut updated = String::with_capacity(text.len() - (end - start) + replacement.len());
    updated.push_str(&text[..start]);
    updated.push_str(&replacement);
    updated.push_str(&text[end..]);

    let after = Lines::new(&updated);
    let region = if after.is_empty() {
        "[empty file]".to_owned()
    } else {
        let added = Lines::new(&replacement).len();
        let from = first.saturating_sub(EDITED_CONTEXT).clamp(1, after.len());
        let to = (first + added.max(1) - 1 + EDITED_CONTEXT).min(after.len());
        after.anchored_range(from, to).join("\n")
    };
    Ok(Applied {
        text: updated,
        region,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn anchors_of(text: &str, from: usize, to: usize) -> AnchorRange {
        let lines = Lines::new(text);
        let anchors: Vec<Anchor> = (from..=to)
            .map(|n| Anchor {
                line: NonZeroUsize::new(n).unwrap(),
                hash: LineHash::of(lines.get(n)),
            })
            .collect();
        AnchorRange::new(&anchors).unwrap()
    }

    /// The anchor of each rendered line, in order (skipping notes and gaps).
    fn rendered_anchors(rendered: &str) -> Vec<(Anchor, String)> {
        rendered
            .split('\n')
            .filter(|l| l.starts_with(|c: char| c.is_ascii_digit()))
            .map(|l| {
                let (anchor, rest) = l.split_once(' ').unwrap_or((l, ""));
                (anchor.parse().unwrap(), rest.to_owned())
            })
            .collect()
    }

    /// The pattern `hearth-agent-context` inventories as a hashline anchor
    /// (`semantic_quality.rs`, `hashline_anchor_pattern`). A copy, so this
    /// format can't drift from it without a red test.
    fn detector() -> &'static regex::Regex {
        static DETECTOR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        DETECTOR.get_or_init(|| regex::Regex::new(r"^\d+:[0-9a-f]{4,64}(?:\s|$)").unwrap())
    }

    #[test]
    fn renders_every_kind_of_line() {
        let text = "use std::io;\n\n\tfn main() {}\r\nlast";
        assert_eq!(
            render(text, LineRange::default(), 1_000).unwrap(),
            "1:c009e4 use std::io;\n\
             2:e3b0c4\n\
             3:068e74 \tfn main() {}\r\n\
             4:3547cb last\n\
             [no newline at end of file]"
        );
        assert_eq!(
            render("", LineRange::default(), 1_000).unwrap(),
            "[empty file]"
        );
    }

    #[test]
    fn anchors_parse_strictly() {
        assert!("12:a3f9c1".parse::<Anchor>().is_ok());
        for bad in [
            "0:a3f9c1",
            "12:A3F9C1",
            "12:a3f9",
            "12:a3f9c1d",
            "+1:a3f9c1",
            ":a3f9c1",
            "12a3f9c1",
            "12:a3f9c1 x",
        ] {
            assert!(bad.parse::<Anchor>().is_err(), "{bad} must not parse");
        }
    }

    #[test]
    fn ranges_must_be_consecutive_and_bounded() {
        let a = |s: &str| s.parse::<Anchor>().unwrap();
        assert!(AnchorRange::new(&[]).is_err());
        assert!(AnchorRange::new(&[a("3:aaaaaa"), a("5:bbbbbb")]).is_err());
        assert!(AnchorRange::new(&[a("4:aaaaaa"), a("3:bbbbbb")]).is_err());
        assert!(AnchorRange::new(&[a("3:aaaaaa"), a("4:bbbbbb")]).is_ok());
        let many: Vec<Anchor> = (1..=MAX_ANCHORS + 1)
            .map(|n| Anchor {
                line: NonZeroUsize::new(n).unwrap(),
                hash: LineHash::of(""),
            })
            .collect();
        assert!(AnchorRange::new(&many).is_err());
        assert!(AnchorRange::new(&many[..MAX_ANCHORS]).is_ok());
    }

    #[test]
    fn a_line_moved_by_an_insert_above_refuses() {
        let before = "a\nb\ntarget\nc\n";
        let range = anchors_of(before, 3, 3);
        // Someone inserts a line above: `target` is now line 4, line 3 is `b`.
        let after = "a\nnew\nb\ntarget\nc\n";
        let refused = apply(after, &range, "changed\n").unwrap_err();
        assert!(
            refused.0.contains("line 3 changed since it was read"),
            "{refused:?}"
        );
        assert!(
            refused.0.contains("4:"),
            "fresh anchors come back: {refused:?}"
        );
    }

    #[test]
    fn a_change_inside_the_range_refuses() {
        let before = "1\n2\n3\n4\n5\n";
        let range = anchors_of(before, 2, 4);
        let after = "1\n2\nTHREE\n4\n5\n";
        let refused = apply(after, &range, "x\n").unwrap_err();
        assert!(refused.0.contains("line 3 changed"), "{refused:?}");
    }

    #[test]
    fn past_the_end_refuses() {
        let range = anchors_of("a\nb\nc\n", 3, 3);
        let refused = apply("a\nb\n", &range, "x").unwrap_err();
        assert!(refused.0.contains("past the end"), "{refused:?}");
    }

    #[test]
    fn edits_replace_delete_and_keep_line_endings() {
        let text = "a\nb\nc\n";
        assert_eq!(
            apply(text, &anchors_of(text, 2, 2), "B").unwrap().text,
            "a\nB\nc\n"
        );
        assert_eq!(
            apply(text, &anchors_of(text, 2, 2), "").unwrap().text,
            "a\nc\n"
        );
        assert_eq!(
            apply(text, &anchors_of(text, 1, 3), "x\ny\n").unwrap().text,
            "x\ny\n"
        );
        // Insert after line 1 by repeating it.
        assert_eq!(
            apply(text, &anchors_of(text, 1, 1), "a\nnew\n")
                .unwrap()
                .text,
            "a\nnew\nb\nc\n"
        );
        // A last line without `\n` stays without one.
        let open = "a\nb";
        assert_eq!(
            apply(open, &anchors_of(open, 2, 2), "B").unwrap().text,
            "a\nB"
        );
        let crlf = "a\r\nb\r\n";
        assert_eq!(
            apply(crlf, &anchors_of(crlf, 1, 1), "A\r\n").unwrap().text,
            "A\r\nb\r\n"
        );
    }

    #[test]
    fn an_edit_shows_the_region_it_changed() {
        let text = "1\n2\n3\n4\n5\n6\n7\n";
        let applied = apply(text, &anchors_of(text, 4, 4), "four\nfour and a half\n").unwrap();
        let shown: Vec<String> = rendered_anchors(&applied.region)
            .into_iter()
            .map(|(_, line)| line)
            .collect();
        assert_eq!(shown, ["2", "3", "four", "four and a half", "5", "6"]);
    }

    #[test]
    fn long_files_are_cut_on_whole_lines() {
        let text: String = (1..=500).map(|n| format!("line number {n}\n")).collect();
        let rendered = render(&text, LineRange::default(), 2_000).unwrap();
        assert!(rendered.chars().count() <= 2_000, "{}", rendered.len());
        let gap = rendered
            .lines()
            .find(|l| l.starts_with("[lines "))
            .expect("a gap marker");
        let lines = Lines::new(&text);
        let anchors = rendered_anchors(&rendered);
        for (anchor, rest) in &anchors {
            assert_eq!(lines.get(anchor.line.get()), rest, "{anchor}");
            assert_eq!(LineHash::of(rest), anchor.hash, "{anchor}");
        }
        // The gap names exactly the lines that are missing.
        let shown: Vec<usize> = anchors.iter().map(|(a, _)| a.line.get()).collect();
        let head_end = shown.windows(2).find(|w| w[1] != w[0] + 1).unwrap();
        assert_eq!(
            gap,
            format!(
                "[lines {}–{} cut; read them with start_line/end_line]",
                head_end[0] + 1,
                head_end[1] - 1
            )
        );
        // ...and reading them by range gives them back.
        let range = LineRange {
            start: NonZeroUsize::new(head_end[0] + 1),
            end: NonZeroUsize::new(head_end[0] + 3),
        };
        let middle = render(&text, range, 2_000).unwrap();
        assert_eq!(
            rendered_anchors(&middle)
                .iter()
                .map(|(a, _)| a.line.get())
                .collect::<Vec<_>>(),
            [head_end[0] + 1, head_end[0] + 2, head_end[0] + 3]
        );
    }

    #[test]
    fn bad_ranges_are_refused() {
        let at = |n| NonZeroUsize::new(n);
        assert!(
            render(
                "a\nb\n",
                LineRange {
                    start: at(3),
                    end: None
                },
                100
            )
            .is_err()
        );
        assert!(
            render(
                "a\nb\n",
                LineRange {
                    start: at(2),
                    end: at(1)
                },
                100
            )
            .is_err()
        );
        assert_eq!(
            render(
                "a\nb\n",
                LineRange {
                    start: at(2),
                    end: at(9)
                },
                100
            )
            .unwrap(),
            format!("2:{} b", LineHash::of("b"))
        );
    }

    // A flag rather than `Just(..)`: a value passed through `Just` inside
    // `prop_flat_map` has no shrink tree, so a failing case could not be
    // minimised. Both shapes still occur, including the empty text and a lone
    // final newline.
    fn text_strategy() -> impl Strategy<Value = String> {
        (
            prop::collection::vec("[a-c \t\r]{0,6}", 0..30),
            any::<bool>(),
        )
            .prop_map(|(lines, final_newline)| {
                let mut text = lines.join("\n");
                if final_newline {
                    text.push('\n');
                }
                text
            })
    }

    proptest! {
        #[test]
        fn rendering_round_trips_and_matches_the_detector(text in text_strategy()) {
            let rendered = render(&text, LineRange::default(), usize::MAX).unwrap();
            let lines = Lines::new(&text);
            let anchors = rendered_anchors(&rendered);
            prop_assert_eq!(anchors.len(), lines.len());
            let mut rebuilt = String::new();
            for (i, (anchor, rest)) in anchors.iter().enumerate() {
                prop_assert_eq!(anchor.line.get(), i + 1);
                prop_assert_eq!(rest.as_str(), lines.get(i + 1));
                push_line(&mut rebuilt, rest, i + 1 < lines.len() || lines.ends_with_newline());
            }
            prop_assert_eq!(&rebuilt, &text);
            for line in rendered.split('\n').filter(|l| l.starts_with(|c: char| c.is_ascii_digit())) {
                prop_assert!(detector().is_match(line.trim()), "{line}");
            }
        }

        #[test]
        fn unchanged_lines_apply(text in text_strategy(), a in 1usize..40, len in 1usize..5) {
            let lines = Lines::new(&text);
            prop_assume!(!lines.is_empty());
            let first = a.min(lines.len());
            let last = (first + len - 1).min(lines.len());
            let original: String = text[lines.starts[first - 1]..lines.end(last)].to_owned();
            let applied = apply(&text, &anchors_of(&text, first, last), &original).unwrap();
            prop_assert_eq!(applied.text, text);
        }

        #[test]
        fn any_changed_line_refuses(text in text_strategy(), a in 1usize..40, len in 1usize..5, pick in 0usize..5) {
            let lines = Lines::new(&text);
            prop_assume!(!lines.is_empty());
            let first = a.min(lines.len());
            let last = (first + len - 1).min(lines.len());
            let changed = first + pick % (last - first + 1);
            let range = anchors_of(&text, first, last);
            let mut edited = String::new();
            for n in 1..=lines.len() {
                let line = if n == changed { format!("{}Z", lines.get(n)) } else { lines.get(n).to_owned() };
                push_line(&mut edited, &line, n < lines.len() || lines.ends_with_newline());
            }
            let refused = apply(&edited, &range, "x\n").unwrap_err();
            let changed_line = format!("line {changed} changed");
            prop_assert!(refused.0.contains(&changed_line), "{:?}", refused);
        }
    }

    fn push_line(out: &mut String, line: &str, newline: bool) {
        out.push_str(line);
        if newline {
            out.push('\n');
        }
    }
}
