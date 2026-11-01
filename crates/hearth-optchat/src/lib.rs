//! OptChat memory for Hearth threads, pure core (no I/O).
//!
//! A thread's messages form an append-only log with a dense sequence from 0.
//! Over it grows a binary tree of one-line summaries: node `(l, i)` covers
//! messages `[i·2^l, (i+1)·2^l)`. The *view* is a list of tree nodes that
//! tiles the whole log under a byte budget. It only appends and merges the
//! most due pair, never splits. Every model call starts from the view instead
//! of a raw transcript, and the agent opens lines again with `zoom`, so
//! nothing is ever compacted away.
//!
//! The caller persists the log, the nodes and the view ([`ViewState`]), calls
//! the compressor model for the nodes [`Tree::plan`] asks for, and freezes the
//! rendered view at the start of each run so every request of that run sends
//! the same bytes.
//!
//! # Where this comes from
//!
//! Ported from Company OS `src/company_os/chat_memory.rs` at `main`
//! `5da7e66ce` (MIT), whose ranking, batching and byte counting follow the
//! JavaScript reference `services/companyos-durable/memory-core.mjs`. The
//! reference's behavioural fixture is checked in unchanged under
//! `tests/fixtures/` and replayed by the tests. Changes from the Company OS
//! port (see `docs/plans/slice-threads.md`, decision T-D3):
//!
//! - **The view is persisted.** [`Tree::restore`] takes the stored view; the
//!   Company OS store re-folded it from message 0 on every load, which can
//!   land on a different view when summaries were built at different times
//!   than the replay assumes, and so break the prompt-cache prefix.
//! - **Turns wait for summaries.** An unbuilt line counts as
//!   [`UNBUILT_PLACEHOLDER`] (as in the reference) and [`Tree::render`]
//!   refuses while the view has one, instead of showing a cut of the message
//!   that changes when its summary arrives. After
//!   [`FALLBACK_AFTER_FAILURES`] compressor failures the caller resolves the
//!   node with [`Tree::give_up`], a deterministic cut that never changes.
//!   Nothing is dropped from a rendered view.
//! - **Our own prompts** (see [`prompts`]); the reference's are adapted from
//!   a gist with no recorded licence.
//! - **A `tool` kind** for tool calls and their results.
//! - **No retention or moderation hiding**, which Company OS needs and Hearth
//!   threads do not yet; timestamps are unix seconds.

pub mod prompts;

use std::collections::{HashMap, HashSet};

use prompts::{COMPACT, compress_step, merge_step};

/// Target and hard size of one summary line, in UTF-8 bytes.
pub const NODE_BYTES: usize = 512;
/// Characters of one message kept (head and tail) for the compressor and zoom.
pub const MESSAGE_CAP_CHARS: usize = 30_000;
/// Appended to a node resolved without the compressor.
pub const FALLBACK_MARK: &str = " [cut: the compressor kept failing]";
/// What an unbuilt line counts as. Byte-identical to the reference, whose
/// fixture counts it.
pub const UNBUILT_PLACEHOLDER: &str = "(not summarized yet: zoom it)";
/// Compressor failures after which a node is resolved by [`Tree::give_up`].
pub const FALLBACK_AFTER_FAILURES: u32 = 10;
/// Bytes of the `<chat>\n` and `</chat>` wrapper around the view's lines.
const CHAT_WRAPPER_BYTES: usize = "<chat>\n</chat>".len();

/// Byte budgets for summary nodes, the rendered view, and compressor context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Size of one summary line.
    pub node_bytes: usize,
    /// Budget of the view the model sees. A batch starts above it and
    /// merges down to half of it.
    pub view_bytes: usize,
    /// Most of the view sent to the compressor as context (its newest lines).
    pub context_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            node_bytes: NODE_BYTES,
            view_bytes: 128_000,
            context_bytes: 32_000,
        }
    }
}

/// The kind of entry in a thread's memory log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// The person's words.
    User,
    /// The agent's replies.
    Talk,
    /// A tool call and its (capped) result.
    Tool,
}

impl MessageKind {
    /// Parse a stored `user`, `talk`, or `tool` tag.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "user" => Some(Self::User),
            "talk" => Some(Self::Talk),
            "tool" => Some(Self::Tool),
            _ => None,
        }
    }

    /// The stable tag used in stored and rendered entries.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Talk => "talk",
            Self::Tool => "tool",
        }
    }
}

/// One logged message. `text` may be left unloaded (`None`) where only the
/// byte size matters: a leaf that already has its summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// The entry's message kind.
    pub kind: MessageKind,
    /// Bytes of `"{kind}: {text}"`.
    pub bytes: usize,
    /// Unix seconds.
    pub at: i64,
    /// Message text, or `None` when its summary is already available.
    pub text: Option<String>,
}

impl LogEntry {
    /// Create a loaded entry and calculate its rendered byte count.
    #[must_use]
    pub fn new(kind: MessageKind, text: impl Into<String>, at: i64) -> Self {
        let text = text.into();
        Self {
            kind,
            bytes: kind.tag().len() + 2 + text.len(),
            at,
            text: Some(text),
        }
    }
}

/// A summary line and the time of the oldest message under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The summary line.
    pub text: String,
    /// Unix seconds.
    pub oldest_at: i64,
}

/// A binary-tree range of log entries: `index * 2^level` through the next
/// `2^level` entries, with the end excluded.
///
/// Fields are public and are not validated on construction. Callers of the
/// range arithmetic must provide a level below 64 and representable bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Part {
    /// Tree level: zero is one log entry.
    pub level: u32,
    /// Zero-based index within this level.
    pub index: u64,
}

impl Part {
    /// The first log sequence covered by this part.
    #[must_use]
    pub const fn start(self) -> u64 {
        self.index << self.level
    }

    /// The number of log entries covered by this part.
    #[must_use]
    pub const fn span(self) -> u64 {
        1 << self.level
    }

    /// The exclusive end of the log range covered by this part.
    #[must_use]
    pub const fn end(self) -> u64 {
        self.start() + self.span()
    }

    fn checked_range(self) -> Option<std::ops::Range<u64>> {
        let span = 1_u64.checked_shl(self.level)?;
        let start = self.index.checked_mul(span)?;
        Some(start..start.checked_add(span)?)
    }

    const fn parent(self) -> Self {
        Self {
            level: self.level + 1,
            index: self.index / 2,
        }
    }
}

/// How a node was resolved; stored with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeSource {
    /// Its source already fit and is the line, word for word.
    Verbatim,
    /// The line came from a compressor response.
    Compressor,
    /// The deterministic cut of [`Tree::fallback_text`].
    Fallback,
}

impl NodeSource {
    /// The stable storage tag for this source.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Verbatim => "verbatim",
            Self::Compressor => "compressor",
            Self::Fallback => "fallback",
        }
    }
}

/// A node resolved by [`Tree::plan`], [`Tree::resolve`] or
/// [`Tree::give_up`], to be persisted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedNode {
    /// Tree part whose summary was resolved.
    pub part: Part,
    /// The resolved summary and its oldest timestamp.
    pub node: Node,
    /// How the summary was produced.
    pub source: NodeSource,
}

/// What [`Tree::plan`] did and what it needs from the compressor.
#[derive(Debug, Default)]
pub struct Plan {
    /// Nodes whose sources fit, already applied to the tree.
    pub verbatim: Vec<ResolvedNode>,
    /// Nodes that need a compressor call now.
    pub build: Vec<Part>,
}

/// One compressor request: a fixed system prompt and one user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompressorRequest {
    /// Fixed compressor system prompt.
    pub system: &'static str,
    /// User message containing sources and available context.
    pub user: String,
}

/// What a zoom resolves to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Zoom {
    /// The two lines under the requested one.
    Lines(String),
    /// The message at this sequence, whole; the caller reads its text.
    Message(u64),
    /// Not a line of this thread.
    Refused(String),
}

/// The part of a tree the caller persists besides the log and the nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewState {
    /// The view's lines, oldest first.
    pub parts: Vec<Part>,
    /// The active batch target in rendered bytes, `None` between batches.
    pub target: Option<usize>,
}

/// Why a stored state cannot be restored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// The parts do not tile `[0, log length)` in order.
    NotATiling(String),
    /// A merged line in the view has no stored node.
    Unbuilt(Part),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotATiling(why) => write!(f, "stored view does not tile the log: {why}"),
            Self::Unbuilt(part) => write!(
                f,
                "stored view line {}+{} has no node",
                part.start(),
                part.span()
            ),
        }
    }
}

impl std::error::Error for RestoreError {}

/// [`Tree::render`] refused: these view lines have no summary yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unbuilt {
    /// View parts whose summaries are not available.
    pub parts: Vec<Part>,
}

/// An in-memory log, its summary nodes, and the current view over them.
pub struct Tree {
    log: Vec<LogEntry>,
    nodes: HashMap<Part, Node>,
    view: Vec<Part>,
    limits: Limits,
    /// The active batch target in rendered bytes, `None` between batches.
    view_target: Option<usize>,
}

/// Index of the most due adjacent sibling pair in `view` whose parent
/// `built` reports built, or `None`. A pair is due by the age of its LAST
/// message, `(T - last) / 2^l`; equal pairs go to the oldest.
#[must_use]
pub fn most_due_pair(view: &[Part], total: u64, built: impl Fn(Part) -> bool) -> Option<usize> {
    let mut best = None;
    let mut best_due = f64::NEG_INFINITY;
    for k in 0..view.len().saturating_sub(1) {
        let (a, b) = (view[k], view[k + 1]);
        if a.level != b.level
            || !a.index.is_multiple_of(2)
            || b.index != a.index + 1
            || !built(a.parent())
        {
            continue;
        }
        let last = (a.index + 2) * a.span() - 1;
        let due = (total as f64 - last as f64) / a.span() as f64;
        if due > best_due {
            best_due = due;
            best = Some(k);
        }
    }
    best
}

/// The view as it holds for the log's first `cut` messages: each line that
/// ends by `cut` stays as it is, and a line that runs past `cut` gives way
/// to the lines below it that end by `cut`, as summaries where `built`
/// reports them and as messages where not. The result tiles `[0, cut)` when
/// `view` tiles a log at least `cut` long, and every merged line in it is
/// built, so it restores over the first `cut` messages and their nodes.
#[must_use]
pub fn view_before(view: &[Part], cut: u64, built: impl Fn(Part) -> bool) -> Vec<Part> {
    fn below(part: Part, cut: u64, built: &impl Fn(Part) -> bool, out: &mut Vec<Part>) {
        if part.start() >= cut {
            return;
        }
        if part.end() <= cut && (part.level == 0 || built(part)) {
            out.push(part);
            return;
        }
        let left = Part {
            level: part.level - 1,
            index: part.index * 2,
        };
        below(left, cut, built, out);
        below(
            Part {
                index: left.index + 1,
                ..left
            },
            cut,
            built,
            out,
        );
    }
    let mut out = Vec::new();
    for &part in view {
        below(part, cut, &built, &mut out);
    }
    out
}

impl Tree {
    /// An empty thread.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            log: Vec::new(),
            nodes: HashMap::new(),
            view: Vec::new(),
            limits,
            view_target: None,
        }
    }

    /// A thread as it was stored: the log, its nodes and its view, taken as
    /// they are (no re-fold), after checking that the view tiles the log and
    /// that every merged line in it is built.
    pub fn restore(
        log: Vec<LogEntry>,
        nodes: HashMap<Part, Node>,
        state: ViewState,
        limits: Limits,
    ) -> Result<Self, RestoreError> {
        for part in nodes.keys().chain(&state.parts) {
            if part.checked_range().is_none() {
                return Err(RestoreError::NotATiling(format!(
                    "coordinate level {} index {} overflows",
                    part.level, part.index
                )));
            }
        }
        let mut next = 0_u64;
        for part in &state.parts {
            if part.start() != next {
                return Err(RestoreError::NotATiling(format!(
                    "line {}+{} where message {next} was expected",
                    part.start(),
                    part.span()
                )));
            }
            if part.level > 0 && !nodes.contains_key(part) {
                return Err(RestoreError::Unbuilt(*part));
            }
            next = part.end();
        }
        if next != log.len() as u64 {
            return Err(RestoreError::NotATiling(format!(
                "lines cover {next} messages, the log has {}",
                log.len()
            )));
        }
        Ok(Self {
            log,
            nodes,
            view: state.parts,
            limits,
            view_target: state.target,
        })
    }

    /// What to persist besides the log and nodes.
    #[must_use]
    pub fn state(&self) -> ViewState {
        ViewState {
            parts: self.view.clone(),
            target: self.view_target,
        }
    }

    /// Append one message to the log and the view.
    pub fn push(&mut self, entry: LogEntry) {
        let index = self.log.len() as u64;
        self.log.push(entry);
        self.view.push(Part { level: 0, index });
        self.fit();
    }

    /// Number of entries in the log.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.log.len() as u64
    }

    /// Whether the log contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.log.is_empty()
    }

    /// Current byte budgets, including any tightened view budget.
    #[must_use]
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Tighten this view's byte budget without splitting or dropping history.
    /// Restoring alone never changes the persisted view; callers explicitly
    /// request this reduction and persist any changed parts or batch target.
    /// Returns whether the persisted view state changed. An irreducible view
    /// may still exceed the budget, so callers retain their final size check.
    pub fn constrain_view(&mut self, bytes: usize) -> bool {
        let before = (self.view.len(), self.view_target);
        self.limits.view_bytes = self.limits.view_bytes.min(bytes);
        if let Some(target) = &mut self.view_target {
            *target = (*target).min(self.limits.view_bytes / 2);
        }
        self.fit();
        before != (self.view.len(), self.view_target)
    }

    /// Current view parts in chronological order.
    #[must_use]
    pub fn view(&self) -> &[Part] {
        &self.view
    }

    /// A stored summary node, whether or not its part is in the current view.
    #[must_use]
    pub fn node(&self, part: Part) -> Option<&Node> {
        self.nodes.get(&part)
    }

    /// The log entry at a zero-based sequence, if it exists.
    #[must_use]
    pub fn entry(&self, seq: u64) -> Option<&LogEntry> {
        self.log.get(usize::try_from(seq).ok()?)
    }

    /// What `part`'s summary is made from: a leaf's message (its kind and
    /// text), or the lines of its two children. `None` when they are not
    /// loaded.
    #[must_use]
    pub fn sources(&self, part: Part) -> Option<[&str; 2]> {
        if part.level == 0 {
            let entry = self.entry(part.index)?;
            return Some([entry.kind.tag(), entry.text.as_deref()?]);
        }
        let (left, right) = self.children(part)?;
        Some([left.text.as_str(), right.text.as_str()])
    }

    fn built(&self, part: Part) -> bool {
        self.nodes.contains_key(&part)
    }

    /// The text a view line shows: its summary, or the placeholder.
    #[must_use]
    pub fn part_text(&self, part: Part) -> &str {
        self.nodes
            .get(&part)
            .map_or(UNBUILT_PLACEHOLDER, |node| node.text.as_str())
    }

    fn oldest_at(&self, part: Part) -> Option<i64> {
        if let Some(node) = self.nodes.get(&part) {
            return Some(node.oldest_at);
        }
        let start = usize::try_from(part.start()).ok()?;
        let end = usize::try_from(part.end()).ok()?.min(self.log.len());
        self.log.get(start..end)?.iter().map(|entry| entry.at).min()
    }

    fn line(&self, part: Part) -> String {
        format!(
            "{}+{}|{}",
            part.start(),
            part.span(),
            flat(self.part_text(part))
        )
    }

    /// Bytes of one rendered line and its newline.
    fn line_bytes(&self, part: Part) -> usize {
        self.line(part).len() + 1
    }

    /// Bytes of the rendered `<chat>` block: every view line with its
    /// newline, plus the wrapper.
    #[must_use]
    pub fn view_bytes(&self) -> usize {
        CHAT_WRAPPER_BYTES
            + self
                .view
                .iter()
                .map(|part| self.line_bytes(*part))
                .sum::<usize>()
    }

    /// The active batch target, `None` between batches.
    #[must_use]
    pub const fn view_target(&self) -> Option<usize> {
        self.view_target
    }

    /// Batch reduction (the sawtooth): once the rendered view passes the
    /// budget and every line is built, merge the most due built pairs until
    /// it is at most half the budget. A batch that runs out of built parents
    /// stays active and resumes on the next push or build; one with no
    /// sibling pair left ends. Between batches lines only append, so the
    /// rendered prefix stays byte-identical.
    fn fit(&mut self) {
        let total = self.len();
        let mut bytes = self.view_bytes();
        let mut target = self.view_target;
        if target.is_none()
            && bytes > self.limits.view_bytes
            && self.view.iter().all(|part| self.built(*part))
        {
            target = Some(self.limits.view_bytes / 2);
        }
        while let Some(goal) = target {
            if bytes <= goal {
                break;
            }
            let Some(k) = most_due_pair(&self.view, total, |parent| self.built(parent)) else {
                break; // resume once a parent is built
            };
            let (a, b) = (self.view[k], self.view[k + 1]);
            let parent = a.parent();
            bytes = bytes + self.line_bytes(parent) - self.line_bytes(a) - self.line_bytes(b);
            self.view.splice(k..k + 2, [parent]);
        }
        self.view_target = target
            .filter(|goal| bytes > *goal && most_due_pair(&self.view, total, |_| true).is_some());
    }

    /// First message whose view line is not built yet.
    fn first_unbuilt(&self) -> u64 {
        self.view
            .iter()
            .find(|part| !self.built(**part))
            .map_or(self.len(), |part| part.start())
    }

    fn ready(&self, part: Part) -> bool {
        if part.level == 0 {
            return self
                .entry(part.index)
                .is_some_and(|entry| entry.text.is_some());
        }
        self.children(part).is_some()
    }

    fn children(&self, part: Part) -> Option<(&Node, &Node)> {
        let left = self.nodes.get(&Part {
            level: part.level.checked_sub(1)?,
            index: part.index * 2,
        })?;
        let right = self.nodes.get(&Part {
            level: part.level - 1,
            index: part.index * 2 + 1,
        })?;
        Some((left, right))
    }

    /// A source that already fits is its own node, without a model call.
    fn verbatim_text(&self, part: Part) -> Option<String> {
        if part.level == 0 {
            let entry = self.entry(part.index)?;
            let text = entry.text.as_ref()?;
            return (entry.bytes <= self.limits.node_bytes)
                .then(|| format!("{}: {text}", entry.kind.tag()));
        }
        let (left, right) = self.children(part)?;
        let joined = format!("{}\n{}", left.text, right.text);
        (joined.len() <= self.limits.node_bytes).then_some(joined)
    }

    /// Resolve every node whose source fits and list up to `max` nodes that
    /// need the compressor: those whose sources are built and whose context
    /// before them is fully summarized. Leaves go in order, one at a time,
    /// each with the view so far as context; merges can run together. `skip`
    /// holds nodes that already failed in this pass.
    pub fn plan(&mut self, max: usize, skip: &HashSet<Part>) -> Plan {
        let mut plan = Plan::default();
        let mut progressed = true;
        while progressed {
            progressed = false;
            plan.build.clear();
            let total = self.len();
            let mut first = self.first_unbuilt();
            let mut level = 0_u32;
            while level < 63 && (1_u64 << level) <= total {
                let span = 1_u64 << level;
                let mut index = 0_u64;
                while (index + 1) * span <= total {
                    let part = Part { level, index };
                    let end = if level == 0 { index } else { part.end() };
                    if end > first {
                        break;
                    }
                    index += 1;
                    if self.built(part) || skip.contains(&part) || !self.ready(part) {
                        continue;
                    }
                    if let Some(text) = self.verbatim_text(part) {
                        let resolved = self.resolve(part, text, NodeSource::Verbatim);
                        plan.verbatim.push(resolved);
                        progressed = true;
                        first = self.first_unbuilt();
                        continue;
                    }
                    if plan.build.len() < max {
                        plan.build.push(part);
                    }
                }
                level += 1;
            }
        }
        plan
    }

    /// The compressor request for one node, or `None` when its sources are
    /// not available.
    #[must_use]
    pub fn request(&self, part: Part) -> Option<CompressorRequest> {
        let step = if part.level == 0 {
            let entry = self.entry(part.index)?;
            compress_step(
                entry.kind.tag(),
                &cap_text(entry.text.as_deref()?, MESSAGE_CAP_CHARS),
            )
        } else {
            let (left, right) = self.children(part)?;
            merge_step(&flat(&left.text), &flat(&right.text))
        };
        let end = if part.level == 0 {
            part.index
        } else {
            part.end()
        };
        let mut context: Vec<String> = Vec::new();
        let mut used = 0;
        for line in self
            .view
            .iter()
            .filter(|view_part| view_part.start() < end)
            .rev()
            .map(|view_part| flat(self.part_text(*view_part)))
        {
            used += line.len() + 1;
            if used > self.limits.context_bytes {
                break;
            }
            context.push(line);
        }
        context.reverse();
        Some(CompressorRequest {
            system: COMPACT,
            user: format!("<chat>\n{}\n</chat>\n\n{step}", context.join("\n")),
        })
    }

    /// A compressor answer as the node's line: trimmed, cut to the node size,
    /// and the deterministic cut when it is empty.
    #[must_use]
    pub fn line_from_reply(&self, part: Part, reply: &str) -> (String, NodeSource) {
        let line = reply.trim();
        if line.is_empty() {
            return (self.fallback_text(part), NodeSource::Fallback);
        }
        (
            cut_bytes(line, self.limits.node_bytes).to_owned(),
            NodeSource::Compressor,
        )
    }

    /// A node's input cut to fit, marked as cut as far as the limit permits.
    /// A merge keeps the head of both halves. The same input always gives the
    /// same line.
    #[must_use]
    pub fn fallback_text(&self, part: Part) -> String {
        let limit = self.limits.node_bytes;
        let marker = if limit < FALLBACK_MARK.len() {
            cut_bytes(FALLBACK_MARK.trim_start(), limit)
        } else {
            FALLBACK_MARK
        };
        let room = limit - marker.len();
        if room == 0 {
            return marker.to_owned();
        }
        if part.level == 0 {
            let text = self
                .entry(part.index)
                .and_then(|entry| {
                    entry
                        .text
                        .as_ref()
                        .map(|text| format!("{}: {text}", entry.kind.tag()))
                })
                .unwrap_or_default();
            return format!("{}{marker}", cut_bytes(&flat(&text), room));
        }
        let half = (room / 2).saturating_sub(1);
        let (left, right) = self
            .children(part)
            .map(|(left, right)| (flat(&left.text), flat(&right.text)))
            .unwrap_or_default();
        format!(
            "{} {}{marker}",
            cut_bytes(&left, half),
            cut_bytes(&right, half)
        )
    }

    /// Apply a summary built for `part` (by the compressor, or found already
    /// stored) to the tree.
    ///
    /// Replaces any node already stored for the part. The caller is responsible
    /// for supplying a valid part and an appropriate summary line and source.
    pub fn resolve(&mut self, part: Part, text: String, source: NodeSource) -> ResolvedNode {
        let oldest_at = self.oldest_at(part).unwrap_or_default();
        let node = Node { text, oldest_at };
        self.nodes.insert(part, node.clone());
        self.fit();
        ResolvedNode { part, node, source }
    }

    /// Resolve `part` with its deterministic cut.
    ///
    /// Callers normally use this after [`FALLBACK_AFTER_FAILURES`] failures;
    /// this method does not count failures or prevent a later replacement.
    /// Persisting and retaining the result keeps the prompt prefix stable.
    pub fn give_up(&mut self, part: Part) -> ResolvedNode {
        let text = self.fallback_text(part);
        self.resolve(part, text, NodeSource::Fallback)
    }

    /// Adopt a node that a concurrent builder stored first.
    ///
    /// Replaces any node already stored for the part; the caller is responsible
    /// for supplying a valid part and the intended persisted node.
    pub fn adopt(&mut self, part: Part, node: Node) {
        self.nodes.insert(part, node);
        self.fit();
    }

    /// View lines with no summary yet. A turn waits until there are none.
    #[must_use]
    pub fn unbuilt(&self) -> Vec<Part> {
        self.view
            .iter()
            .copied()
            .filter(|part| !self.built(*part))
            .collect()
    }

    /// Number of current view parts whose summaries are not built yet.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.view.iter().filter(|part| !self.built(**part)).count()
    }

    /// The view as the model sees it: every line, oldest first, inside
    /// `<chat>` tags. Refused while a line has no summary, because showing
    /// anything else there would change those bytes when the summary lands.
    pub fn render(&self) -> Result<String, Unbuilt> {
        let unbuilt = self.unbuilt();
        if !unbuilt.is_empty() {
            return Err(Unbuilt { parts: unbuilt });
        }
        let mut out = String::with_capacity(self.view_bytes());
        out.push_str("<chat>\n");
        for part in &self.view {
            out.push_str(&self.line(*part));
            out.push('\n');
        }
        out.push_str("</chat>");
        Ok(out)
    }

    /// [`render`](Self::render), and the byte offsets that end each whole
    /// group of `lines_per_block` view lines. A provider that caches by
    /// content block can cut the view there: while the view only grows, the
    /// next turn's groups start with the same bytes, so the cache keeps them.
    pub fn render_blocks(&self, lines_per_block: usize) -> Result<(String, Vec<usize>), Unbuilt> {
        let out = self.render()?;
        let mut ends = Vec::new();
        if lines_per_block > 0 {
            let mut at = "<chat>\n".len();
            for (i, part) in self.view.iter().enumerate() {
                at += self.line_bytes(*part);
                if (i + 1) % lines_per_block == 0 {
                    ends.push(at);
                }
            }
        }
        Ok((out, ends))
    }

    /// Open line `id+n` into its two halves; `n = 1` asks for the message
    /// whole, which the caller reads.
    #[must_use]
    pub fn zoom(&self, id: u64, n: u64) -> Zoom {
        let valid = n >= 1
            && n.is_power_of_two()
            && id.is_multiple_of(n)
            && id.checked_add(n).is_some_and(|end| end <= self.len());
        if !valid {
            return Zoom::Refused(format!("No line {id}+{n}."));
        }
        if n == 1 {
            return Zoom::Message(id);
        }
        let level = n.trailing_zeros();
        let part = Part {
            level,
            index: id / n,
        };
        let lines = [part.index * 2, part.index * 2 + 1]
            .into_iter()
            .map(|index| {
                self.line(Part {
                    level: level - 1,
                    index,
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
        Zoom::Lines(lines)
    }

    /// When message `id` was written, in unix seconds.
    #[must_use]
    pub fn date(&self, id: u64) -> Option<i64> {
        self.entry(id).map(|entry| entry.at)
    }
}

/// Newlines shown as spaces, so a line stays one line.
#[must_use]
pub fn flat(text: &str) -> String {
    text.replace("\r\n", " ").replace('\n', " ")
}

/// Cut at a byte offset without splitting a UTF-8 character.
#[must_use]
pub fn cut_bytes(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Keep the head and tail of an oversized text, with a note of what was cut.
#[must_use]
pub fn cap_text(text: &str, cap: usize) -> String {
    let count = text.chars().count();
    if count <= cap {
        return text.to_owned();
    }
    let half = cap / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!("{head}\n[… {} characters cut …]\n{tail}", count - 2 * half)
}
