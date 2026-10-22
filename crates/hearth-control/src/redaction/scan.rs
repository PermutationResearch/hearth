//! Slice 3: scanning stored text with a profile's [`Matcher`], and writing
//! what it finds.
//!
//! - **Text.** A JSON value is scanned leaf by leaf: every string, at any
//!   depth, is redacted on its own; object keys, numbers and the value's
//!   shape are kept. A text column is one leaf, cut to its column's limit if
//!   a marker made it longer. The same text and the same profile always give
//!   the same result.
//! - **Receipts.** Each item scanned gets a receipt: its content's digest
//!   after the scan, for this profile. An item that still matches its receipt
//!   is skipped, so a second pass reads only and writes nothing.
//! - **A thread** ([`scan_thread`]) is scanned with every thread its memory
//!   passes through (its predecessors and successors): their journals and
//!   memory together, in one transaction (`threads::redact_chain`), then each
//!   one's other stores item by item.
//! - **A store** ([`scan_store`]) is scanned a page at a time, in key order;
//!   slice 4 cuts runs into such pages.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::profiles::Profile;
use super::rules::Matcher;
use super::stores::{self, Item, MEMORY, STORES, Store, Written};
use crate::db::GenericClient;
use crate::{Error, Result};

/// Findings per rule id. Never the text found.
pub type Counts = BTreeMap<String, u64>;

/// Add `more` into `into`.
pub fn add(into: &mut Counts, more: &Counts) {
    for (rule, n) in more {
        *into.entry(rule.clone()).or_insert(0) += n;
    }
}

/// `value` with every string leaf redacted, and what was found.
pub fn redact_json(matcher: &Matcher, value: &Value) -> (Value, Counts) {
    let mut counts = Counts::new();
    let out = walk(matcher, value, &mut counts);
    (out, counts)
}

fn walk(matcher: &Matcher, value: &Value, counts: &mut Counts) -> Value {
    match value {
        Value::String(text) => {
            let (out, found) = matcher.redact(text);
            add(counts, &found);
            Value::String(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| walk(matcher, v, counts)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), walk(matcher, v, counts)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Items of one table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableCounts {
    pub scanned: u64,
    pub skipped: u64,
    pub redacted: u64,
}

/// What a scan did. Counts and opaque ids only, never text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    /// Per table (`thread_events` or a store).
    pub tables: BTreeMap<String, TableCounts>,
    /// What was redacted, per rule.
    pub findings: Counts,
    /// Receipts written for items that needed no change.
    pub receipts: u64,
    /// Items whose text was cut to its column's limit after redaction.
    pub cut: u64,
    /// Memory messages that did not hold what the journal implied before the
    /// scan: scanned on their own, and still reported by `memory_check`.
    pub memory_unmatched: u64,
    /// Secrets found only in memory messages remade from the journal: the
    /// journal holds them in a form no rule matches (a joined or cut text
    /// shows them). Redacted in memory; the journal keeps them.
    pub memory_only: Counts,
    /// Summaries whose digest was recomputed over their redacted sources.
    pub summaries_redigested: u64,
    /// Items that changed since they were read: scan them again.
    pub stale: u64,
    /// Threads left for later: a turn is running in one, or waits for an
    /// approval.
    pub busy: BTreeSet<Uuid>,
    /// Items left for later for the same reason, outside a thread scan.
    pub deferred: u64,
    /// Items the database refused (a uniqueness or length limit), per table.
    pub refused: BTreeMap<String, u64>,
    /// The scan stopped at its fence: its run was paused, cancelled or
    /// replaced, or its profile retired. Nothing after that was written.
    pub fenced: bool,
}

impl Report {
    pub(crate) fn table(&mut self, table: &str) -> &mut TableCounts {
        self.tables.entry(table.to_owned()).or_default()
    }

    /// Items rewritten, over all tables.
    pub fn redacted(&self) -> u64 {
        self.tables.values().map(|t| t.redacted).sum()
    }

    /// Items scanned, over all tables.
    pub fn scanned(&self) -> u64 {
        self.tables.values().map(|t| t.scanned).sum()
    }

    /// Whether the scan wrote anything: a redaction or a receipt.
    pub fn wrote(&self) -> bool {
        self.redacted() > 0 || self.receipts > 0
    }

    /// Add what `other` did.
    pub fn add(&mut self, other: &Report) {
        for (table, counts) in &other.tables {
            let into = self.table(table);
            into.scanned += counts.scanned;
            into.skipped += counts.skipped;
            into.redacted += counts.redacted;
        }
        add(&mut self.findings, &other.findings);
        self.receipts += other.receipts;
        self.cut += other.cut;
        self.memory_unmatched += other.memory_unmatched;
        add(&mut self.memory_only, &other.memory_only);
        self.summaries_redigested += other.summaries_redigested;
        self.stale += other.stale;
        self.busy.extend(other.busy.iter().copied());
        self.deferred += other.deferred;
        add(&mut self.refused, &other.refused);
        self.fenced |= other.fenced;
    }
}

/// The run a scan writes for, as a worker claimed it: each write goes
/// through only while the run is in one of `states` at `generation` and its
/// profile is published. The check and the write are one statement that
/// holds both rows (`FOR SHARE`), so a pause, cancel or retire waits for a
/// write in progress and stops every later one (`Report::fenced`).
#[derive(Clone, Copy, Debug)]
pub struct Fence {
    pub run: Uuid,
    pub generation: i32,
    pub states: &'static [&'static str],
}

impl Fence {
    /// The fence as a `WITH fence AS (...)` query taking its run, generation
    /// and states as parameters `$n`, `$n+1` and `$n+2`.
    pub(crate) fn sql(first: usize) -> String {
        format!(
            "SELECT 1 FROM redaction_runs r JOIN redaction_profiles p ON p.id = r.profile_id
              WHERE r.id = ${first} AND r.generation = ${} AND r.state = ANY(${})
                AND p.status = 'published'
                FOR SHARE OF r, p",
            first + 1,
            first + 2
        )
    }
}

fn published(profile: &Profile) -> Result<()> {
    if profile.status != "published" {
        return Err(Error::Conflict(format!(
            "redaction profile {} is {}; only a published profile redacts",
            profile.id, profile.status
        )));
    }
    Ok(())
}

/// Scan `thread` with every thread its memory passes through: their journals
/// and memory together, then each one's other stores. A thread that is
/// running, or waiting for an approval, is left for later (`busy`). With a
/// fence, the scan stops at the first write it refuses (`fenced`).
pub async fn scan_thread(
    client: &mut deadpool_postgres::ClientWrapper,
    profile: &Profile,
    matcher: &Matcher,
    run: Uuid,
    fence: Option<&Fence>,
    thread: Uuid,
) -> Result<Report> {
    published(profile)?;
    let mut report = Report::default();
    let chain =
        crate::threads::redact_chain(client, profile.id, matcher, run, fence, thread, &mut report)
            .await?;
    for id in chain {
        if report.fenced {
            break;
        }
        if report.busy.contains(&id) {
            continue;
        }
        for store in STORES
            .iter()
            .filter(|s| s.thread.is_some() && !MEMORY.contains(&s.table))
        {
            let items = stores::of_thread(&*client, store, profile.id, id).await?;
            scan_items(
                &*client,
                store,
                profile.id,
                matcher,
                run,
                fence,
                items,
                &mut report,
            )
            .await?;
            if report.fenced {
                break;
            }
        }
    }
    Ok(report)
}

/// Scan up to `limit` items of `table` after `after` (a key a previous page
/// returned). Returns the report and the key to continue after, if any item
/// was read. The memory stores are scanned only with their journal
/// ([`scan_thread`]). With a fence, the page stops at the first write it
/// refuses (`fenced`).
#[allow(clippy::too_many_arguments)]
pub async fn scan_store(
    client: &impl GenericClient,
    profile: &Profile,
    matcher: &Matcher,
    run: Uuid,
    fence: Option<&Fence>,
    table: &str,
    after: Option<&Value>,
    limit: i64,
) -> Result<(Report, Option<Value>)> {
    published(profile)?;
    let store = stores::store(table)
        .ok_or_else(|| Error::Invalid(format!("{table} is not a store redaction covers")))?;
    if MEMORY.contains(&table) {
        return Err(Error::Invalid(format!(
            "{table} is redacted with its thread's journal; scan the thread"
        )));
    }
    let items = stores::page(client, store, profile.id, after, limit).await?;
    let next = items.last().map(|item| item.key.clone());
    let mut report = Report::default();
    scan_items(
        client,
        store,
        profile.id,
        matcher,
        run,
        fence,
        items,
        &mut report,
    )
    .await?;
    Ok((report, next))
}

/// Scan each item and write what changed, one item at a time: each write is
/// its own short transaction.
#[allow(clippy::too_many_arguments)]
async fn scan_items(
    client: &impl GenericClient,
    store: &Store,
    profile: Uuid,
    matcher: &Matcher,
    run: Uuid,
    fence: Option<&Fence>,
    items: Vec<Item>,
    report: &mut Report,
) -> Result<()> {
    for item in items {
        if item.fresh {
            report.table(store.table).skipped += 1;
            continue;
        }
        report.table(store.table).scanned += 1;
        let (content, found, cut) = stores::redact_content(store, matcher, &item.content);
        let written = if content == item.content {
            Written::Unchanged
        } else {
            stores::write(
                client,
                store.table,
                &item.key,
                &item.digest,
                &content,
                profile,
                run,
                fence,
                &found,
            )
            .await?
        };
        match written {
            Written::Applied => {
                report.table(store.table).redacted += 1;
                add(&mut report.findings, &found);
                if cut {
                    report.cut += 1;
                }
            }
            Written::Unchanged => {
                stores::receipt(client, store.table, &item.key, profile, &item.digest).await?;
                report.receipts += 1;
            }
            Written::Stale => report.stale += 1,
            Written::Busy => report.deferred += 1,
            Written::Refused(_) => *report.refused.entry(store.table.to_owned()).or_insert(0) += 1,
            Written::Fenced => {
                report.fenced = true;
                return Ok(());
            }
        }
    }
    Ok(())
}
