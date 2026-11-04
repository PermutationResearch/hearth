//! The stores other than the journal (migration 37): what each one holds, how
//! a scan reads its items, and how a redaction of one is written. Only
//! `redact_stored()` changes a store, and only the stores its migration
//! lists; [`STORES`] says the same here, and a test holds the two together.

use serde_json::{Value, json};
use uuid::Uuid;

use super::rules::Matcher;
use super::scan::{Counts, Fence, redact_json};
use crate::db::GenericClient;
use crate::{Error, Result};

/// A column a redaction may change.
pub struct Column {
    pub name: &'static str,
    /// `jsonb`, scanned leaf by leaf; otherwise `text`.
    pub json: bool,
    /// The column's length limit in characters: a marker can be longer than
    /// what it replaced, so redacted text is cut to fit.
    pub max_chars: Option<usize>,
    /// Scanned for secrets. A column that is not scanned is derived from the
    /// others (a papercut's fingerprint, a summary's digest).
    pub scanned: bool,
}

const fn text(name: &'static str, max_chars: Option<usize>) -> Column {
    Column {
        name,
        json: false,
        max_chars,
        scanned: true,
    }
}

const fn json(name: &'static str) -> Column {
    Column {
        name,
        json: true,
        max_chars: None,
        scanned: true,
    }
}

const fn derived(name: &'static str) -> Column {
    Column {
        name,
        json: false,
        max_chars: None,
        scanned: false,
    }
}

/// A store: its table, key columns (name, SQL type), text columns, and the
/// column naming the thread a row belongs to.
pub struct Store {
    pub table: &'static str,
    pub key: &'static [(&'static str, &'static str)],
    pub columns: &'static [Column],
    pub thread: Option<&'static str>,
}

/// Every store, as migration 37 lists them.
pub const STORES: &[Store] = &[
    Store {
        table: "job_reconciliations",
        key: &[("id", "uuid")],
        columns: &[text("evidence", Some(2000))],
        thread: None,
    },
    Store {
        table: "thread_memory_log",
        key: &[("thread_id", "uuid"), ("seq", "bigint")],
        columns: &[text("text", None)],
        thread: Some("thread_id"),
    },
    Store {
        table: "thread_memory_nodes",
        key: &[
            ("thread_id", "uuid"),
            ("level", "integer"),
            ("idx", "bigint"),
        ],
        columns: &[text("text", None), derived("digest")],
        thread: Some("thread_id"),
    },
    Store {
        table: "thread_tool_calls",
        key: &[("thread_id", "uuid"), ("call_id", "text")],
        columns: &[json("arguments")],
        thread: Some("thread_id"),
    },
    Store {
        table: "thread_provider_state",
        key: &[("thread_id", "uuid"), ("seq", "bigint")],
        columns: &[json("items")],
        thread: Some("thread_id"),
    },
    Store {
        table: "threads",
        key: &[("id", "uuid")],
        columns: &[
            text("title", Some(200)),
            text("verify", Some(4096)),
            text("preamble", None),
        ],
        thread: Some("id"),
    },
    Store {
        table: "model_calls",
        key: &[("id", "bigint")],
        columns: &[text("error", None)],
        thread: Some("thread_id"),
    },
    Store {
        table: "thread_renders",
        key: &[("id", "bigint")],
        columns: &[text("title", Some(200)), text("html", None)],
        thread: Some("thread_id"),
    },
    Store {
        table: "papercuts",
        key: &[("id", "bigint")],
        columns: &[
            text("summary", Some(500)),
            text("resolution_note", None),
            derived("fingerprint"),
        ],
        thread: None,
    },
    Store {
        table: "papercut_occurrences",
        key: &[("id", "bigint")],
        columns: &[text("detail", Some(2000))],
        thread: Some("thread_id"),
    },
    Store {
        table: "notifications",
        key: &[("id", "bigint")],
        columns: &[text("title", Some(300)), text("body", Some(600))],
        thread: Some("thread_id"),
    },
    Store {
        table: "machine_tasks",
        key: &[("id", "bigint")],
        columns: &[
            text("title", Some(200)),
            text("detail", Some(4000)),
            text("note", Some(2000)),
        ],
        thread: None,
    },
    Store {
        table: "task_events",
        key: &[("id", "bigint")],
        columns: &[json("detail")],
        thread: Some("thread_id"),
    },
    Store {
        table: "routines",
        key: &[("id", "uuid")],
        columns: &[
            text("name", Some(100)),
            text("message", None),
            text("verify", None),
            text("paused_reason", Some(500)),
        ],
        thread: None,
    },
    Store {
        table: "routine_firings",
        key: &[("id", "bigint")],
        columns: &[text("detail", Some(500))],
        thread: None,
    },
    Store {
        table: "teammates",
        key: &[("id", "uuid")],
        columns: &[
            text("name", Some(100)),
            text("brief", Some(4000)),
            text("verify", None),
        ],
        thread: None,
    },
    Store {
        table: "teammate_asks",
        key: &[("id", "bigint")],
        columns: &[
            text("message", None),
            text("title", Some(200)),
            text("detail", Some(500)),
        ],
        thread: None,
    },
    Store {
        table: "provider_runtime_observations",
        key: &[("session_id", "uuid"), ("event_id", "text")],
        columns: &[json("payload")],
        thread: Some("thread_id"),
    },
    Store {
        table: "provider_native_permissions",
        key: &[("id", "uuid")],
        columns: &[json("request_payload")],
        thread: None,
    },
    Store {
        table: "durable_refs",
        key: &[("id", "uuid")],
        columns: &[text("label", Some(200)), text("path", Some(4096))],
        thread: Some("thread_id"),
    },
    Store {
        table: "notes",
        key: &[("id", "bigint")],
        columns: &[text("text", Some(300))],
        thread: None,
    },
    Store {
        table: "thread_notes",
        key: &[("thread_id", "uuid")],
        columns: &[text("text", Some(19500))],
        thread: Some("thread_id"),
    },
    Store {
        table: "skills",
        key: &[("id", "uuid")],
        columns: &[text("description", Some(200)), text("body", Some(20000))],
        thread: None,
    },
    Store {
        table: "loops",
        key: &[("id", "uuid")],
        columns: &[
            text("prompt", Some(20000)),
            text("exit", Some(4096)),
            text("verify", Some(4096)),
            text("reason", Some(2000)),
        ],
        thread: None,
    },
    Store {
        table: "loop_iterations",
        key: &[("loop_id", "uuid"), ("number", "integer")],
        columns: &[text("output", Some(2000))],
        thread: Some("thread_id"),
    },
    Store {
        table: "eval_cases",
        key: &[("id", "bigint")],
        columns: &[json("grader"), json("replies")],
        thread: Some("thread_id"),
    },
    Store {
        table: "eval_runs",
        key: &[("id", "uuid")],
        columns: &[json("overrides")],
        thread: None,
    },
    Store {
        table: "note_proposals",
        key: &[("id", "bigint")],
        columns: &[text("text", Some(300))],
        thread: Some("thread_id"),
    },
    Store {
        table: "approval_rules",
        key: &[("id", "bigint")],
        columns: &[json("command"), text("reason", Some(300))],
        thread: None,
    },
    Store {
        table: "boards",
        key: &[("id", "uuid")],
        columns: &[text("name", Some(100))],
        thread: None,
    },
    Store {
        table: "board_posts",
        key: &[("board_id", "uuid"), ("seq", "bigint")],
        columns: &[text("text", Some(2048))],
        thread: Some("author_thread"),
    },
    Store {
        table: "goal_runs",
        key: &[("id", "uuid")],
        columns: &[text("review", Some(4000)), text("reason", Some(2000))],
        thread: None,
    },
    // A redaction may cut through markup; a snapshot that then fails the
    // sanitizer's check is served as source (`renders::still_clean`).
    Store {
        table: "thread_render_snapshots",
        key: &[
            ("render_id", "bigint"),
            ("scheme", "text"),
            ("width", "integer"),
        ],
        columns: &[text("html", None)],
        thread: Some("thread_id"),
    },
];

/// The memory stores are redacted with their thread's journal, in one
/// transaction (`threads::redact_chain`), never on their own.
pub const MEMORY: [&str; 2] = ["thread_memory_log", "thread_memory_nodes"];

pub fn store(table: &str) -> Option<&'static Store> {
    STORES.iter().find(|s| s.table == table)
}

/// One item as read: its key and content as PostgreSQL builds them (the
/// content is every text column, by name), the content's digest, and whether
/// the profile's receipt still matches it.
pub struct Item {
    pub key: Value,
    pub content: Value,
    pub digest: [u8; 32],
    pub fresh: bool,
}

fn build(columns: impl Iterator<Item = &'static str>) -> String {
    columns
        .map(|c| format!("'{c}', t.{c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The items of `store` matching `filter` (SQL over `t`; `$1` is the
/// profile), in key order, then `tail`.
fn select(store: &Store, filter: &str, tail: &str) -> String {
    let key = build(store.key.iter().map(|(c, _)| *c));
    let content = build(store.columns.iter().map(|c| c.name));
    let order = store
        .key
        .iter()
        .map(|(c, _)| format!("t.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT k.key, k.content, sha256(convert_to(k.content::text, 'UTF8')),
                coalesce(r.sha256 = sha256(convert_to(k.content::text, 'UTF8')), false)
           FROM {table} t
          CROSS JOIN LATERAL (SELECT jsonb_build_object({key}) AS key,
                                     jsonb_build_object({content}) AS content) k
           LEFT JOIN redaction_receipts r
             ON r.table_name = '{table}' AND r.key = k.key AND r.profile_id = $1
          WHERE {filter}
          ORDER BY {order} {tail}",
        table = store.table,
    )
}

/// A failed read of `store`, with PostgreSQL's reason (the error's own text
/// is only "db error").
fn unreadable(store: &Store, e: tokio_postgres::Error) -> Error {
    match e.as_db_error() {
        Some(db) => Error::Internal(format!("reading {}: {}", store.table, db.message())),
        None => e.into(),
    }
}

fn item(row: &tokio_postgres::Row) -> Item {
    let digest: Vec<u8> = row.get(2);
    Item {
        key: row.get(0),
        content: row.get(1),
        digest: digest.try_into().expect("sha256 is 32 bytes"),
        fresh: row.get(3),
    }
}

/// The items of `store` that belong to `thread`.
pub async fn of_thread(
    client: &impl GenericClient,
    store: &Store,
    profile: Uuid,
    thread: Uuid,
) -> Result<Vec<Item>> {
    let column = store
        .thread
        .ok_or_else(|| Error::Internal(format!("{} rows belong to no thread", store.table)))?;
    let sql = select(store, &format!("t.{column} = $2"), "");
    Ok(client
        .query(&sql, &[&profile, &thread])
        .await
        .map_err(|e| unreadable(store, e))?
        .iter()
        .map(item)
        .collect())
}

/// Up to `limit` items of `store` after `after` (a key as an item gives it),
/// in key order.
pub async fn page(
    client: &impl GenericClient,
    store: &Store,
    profile: Uuid,
    after: Option<&Value>,
    limit: i64,
) -> Result<Vec<Item>> {
    let rows = match after {
        None => client
            .query(&select(store, "true", "LIMIT $2"), &[&profile, &limit])
            .await
            .map_err(|e| unreadable(store, e))?,
        Some(after) => {
            let columns = store
                .key
                .iter()
                .map(|(c, _)| format!("t.{c}"))
                .collect::<Vec<_>>()
                .join(", ");
            let values = store
                .key
                .iter()
                .map(|(c, ty)| format!("($2::jsonb ->> '{c}')::{ty}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = select(store, &format!("({columns}) > ({values})"), "LIMIT $3");
            client
                .query(&sql, &[&profile, after, &limit])
                .await
                .map_err(|e| unreadable(store, e))?
        }
    };
    Ok(rows.iter().map(item).collect())
}

/// What a store item looks like after the scan, and what was found. Each
/// text column is redacted on its own and cut to its limit; each JSON column
/// leaf by leaf; derived columns follow what they derive from.
pub fn redact_content(store: &Store, matcher: &Matcher, content: &Value) -> (Value, Counts, bool) {
    let mut out = content.clone();
    let mut counts = Counts::new();
    let mut cut = false;
    for column in store.columns.iter().filter(|c| c.scanned) {
        let value = &content[column.name];
        let (redacted, found) = if column.json {
            redact_json(matcher, value)
        } else if let Some(text) = value.as_str() {
            let (mut redacted, found) = matcher.redact(text);
            if let Some(max) = column.max_chars
                && redacted.chars().count() > max
            {
                redacted = redacted.chars().take(max).collect();
                cut = true;
            }
            (json!(redacted), found)
        } else {
            (value.clone(), Counts::new())
        };
        super::scan::add(&mut counts, &found);
        out[column.name] = redacted;
    }
    // A papercut's fingerprint is its summary, normalized: keep it so.
    if store.table == "papercuts" && out["summary"] != content["summary"] {
        out["fingerprint"] = json!(crate::papercuts::fingerprint(
            out["summary"].as_str().unwrap_or_default()
        ));
    }
    (out, counts, cut)
}

/// What one write through `redact_stored()` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    Applied,
    /// The item changed since it was read.
    Stale,
    Unchanged,
    /// Its thread is running or waiting for an approval.
    Busy,
    /// The database refused the new content: a uniqueness or length limit.
    Refused(String),
    /// The write's fence refused it: nothing was written.
    Fenced,
}

/// Redact one item through `redact_stored()`. With a fence, the fence and
/// the write are one statement: the write happens only if the fence holds.
#[allow(clippy::too_many_arguments)]
pub async fn write(
    client: &impl GenericClient,
    table: &str,
    key: &Value,
    expected: &[u8; 32],
    content: &Value,
    profile: Uuid,
    run: Uuid,
    fence: Option<&Fence>,
    findings: &Counts,
) -> Result<Written> {
    let findings = serde_json::to_value(findings)
        .map_err(|e| Error::Internal(format!("redaction findings: {e}")))?;
    let expected = expected.as_slice();
    let row = match fence {
        None => {
            client
                .query_opt(
                    "SELECT redact_stored($1, $2, $3, $4, $5, $6, $7)",
                    &[&table, key, &expected, content, &profile, &run, &findings],
                )
                .await
        }
        Some(fence) => {
            client
                .query_opt(
                    &format!(
                        "WITH fence AS ({}) SELECT redact_stored($1, $2, $3, $4, $5, $6, $7) FROM fence",
                        Fence::sql(8)
                    ),
                    &[
                        &table,
                        key,
                        &expected,
                        content,
                        &profile,
                        &run,
                        &findings,
                        &fence.run,
                        &fence.generation,
                        &fence.states,
                    ],
                )
                .await
        }
    };
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return Ok(Written::Fenced),
        Err(e) => {
            use tokio_postgres::error::SqlState;
            return match e.as_db_error() {
                Some(db) if db.code() == &SqlState::RAISE_EXCEPTION => {
                    Err(Error::Invalid(db.message().to_owned()))
                }
                Some(db)
                    if db.code() == &SqlState::UNIQUE_VIOLATION
                        || db.code() == &SqlState::CHECK_VIOLATION =>
                {
                    Ok(Written::Refused(db.message().to_owned()))
                }
                _ => Err(e.into()),
            };
        }
    };
    match row.get::<_, &str>(0) {
        "applied" => Ok(Written::Applied),
        "stale" => Ok(Written::Stale),
        "unchanged" => Ok(Written::Unchanged),
        "busy" => Ok(Written::Busy),
        other => Err(Error::Internal(format!("redact_stored returned {other:?}"))),
    }
}

/// Record that `profile` scanned `key`'s content as it is (`digest`).
pub async fn receipt(
    client: &impl GenericClient,
    table: &str,
    key: &Value,
    profile: Uuid,
    digest: &[u8; 32],
) -> Result<()> {
    client
        .execute(
            "INSERT INTO redaction_receipts (table_name, key, profile_id, sha256)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (table_name, key, profile_id)
                 DO UPDATE SET sha256 = EXCLUDED.sha256, at = clock_timestamp()",
            &[&table, key, &profile, &digest.as_slice()],
        )
        .await?;
    Ok(())
}
