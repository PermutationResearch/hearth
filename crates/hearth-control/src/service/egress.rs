//! Guest egress, on the control plane (docs/plans/guest-egress.md): each host's
//! request log comes in beside the usage sample, one bounded read at a time,
//! and a read's rows and its cursor commit together. A crash re-reads the
//! lines; the unique key on file and offset drops what was already stored.
//!
//! A request is a row. A denial is also an event: an audit row, and for a name
//! not on the allowlist a papercut naming the operator's config file. Both come
//! only from rows this read actually inserted, so a re-read repeats neither.
//!
//! A refused name can be asked for by someone who may view the machine, and
//! only an instance admin decides (E-11). The approved names here are the truth;
//! the host holds a copy, and each read of its log says what its copy's digest
//! is, so a host that was down at a decision is brought up to date.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::{self, Event, Outcome};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::{self, Host};
use crate::{Error, Result, papercuts};

/// Reads per host per tick; each carries at most 64 KiB of log. A busier host
/// falls behind for a while rather than holding the tick.
const MAX_READS: usize = 32;
/// Distinct (machine, host, reason) denials recorded per read. A guest chooses
/// the names it asks for, so without this it chooses how many rows it writes.
const MAX_DENIALS: usize = 32;
const MAX_METHOD: usize = 32;
const MAX_HOST: usize = 1024;
const MAX_REASON: usize = 32;
/// Reasons a person should hear about. The others are shortages and failures
/// on this side (`busy`, `upstream`, `unresolvable`, `malformed`), which stay
/// rows in the table.
const JOURNALED: [&str; 6] = [
    "allowlist",
    "port",
    "private_range",
    "bytes",
    "tunnels",
    "dns_rate",
];
/// How long a proxied request stays in `egress_requests`, and a DNS lookup,
/// which is far more common and worth less after a week. The host's own log
/// keeps seven days as well, and refusals stay in the audit chain for good.
const KEEP_REQUEST_DAYS: i32 = 30;
const KEEP_DNS_DAYS: i32 = 7;
/// Rows removed per kind per tick, so a backlog cannot hold a long transaction.
const PRUNE_BATCH: i64 = 5000;
/// What the operator edits; a denial's papercut names it.
const CONFIG_FILE: &str = "/etc/hearth/egress.toml";
/// Approved names per host. The whole list travels in one host request, which
/// is limited to 64 KiB; hearth-host refuses more than this too.
const MAX_APPROVED: usize = 1000;
const MAX_APPROVED_BYTES: usize = 60 * 1024;

/// What one host's log gave up in one tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ingested {
    /// Rows stored.
    pub rows: u64,
    /// Lines that could not be read as a log row, and were skipped.
    pub skipped: u64,
    /// Why the host's approved names could not be brought up to date. The log
    /// came in regardless; the next tick tries again.
    pub approved_error: Option<String>,
}

/// What one read of a host's log did.
#[derive(Default)]
struct ReadDone {
    rows: u64,
    skipped: u64,
    more: bool,
    /// The digest the host reported, when it has egress at all.
    reported: Option<Option<String>>,
}

/// One read of a host's log, as `{"op":"egress_log"}` replies.
#[derive(Debug, Default, Deserialize)]
struct LogRead {
    #[serde(default)]
    enabled: bool,
    file: Option<String>,
    identity: Option<String>,
    #[serde(default)]
    next: i64,
    #[serde(default)]
    lines: Vec<LogLine>,
    next_file: Option<String>,
    #[serde(default)]
    more: bool,
    #[serde(default)]
    slots: BTreeMap<u16, String>,
    #[serde(default)]
    allow_digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LogLine {
    offset: i64,
    text: String,
}

/// A log row, either shape: the proxy's or `kind: "dns"`.
#[derive(Debug, Deserialize)]
struct Row {
    at: String,
    slot: u16,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    method: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    transport: String,
    #[serde(default)]
    name: String,
    status: i64,
    #[serde(default)]
    up: u64,
    #[serde(default)]
    down: u64,
    #[serde(default)]
    ms: u64,
    #[serde(default)]
    denied: Option<String>,
}

/// A row as stored: bounded, with no byte PostgreSQL's text refuses.
#[derive(Debug, PartialEq)]
struct Stored {
    slot: i32,
    at_seconds: f64,
    kind: &'static str,
    method: String,
    host: String,
    port: i32,
    status: i32,
    up: i64,
    down: i64,
    ms: i64,
    denied: Option<String>,
}

/// Cut to `max` characters, without NUL. Log text is partly chosen by a guest;
/// one bad line must never stop a host's log at a statement that always fails.
fn clean(value: &str, max: usize) -> String {
    value.chars().filter(|c| *c != '\0').take(max).collect()
}

/// A log line as a row to store; `None` when it is not one.
fn parse_row(text: &str) -> Option<Stored> {
    let row: Row = serde_json::from_str(text).ok()?;
    let at: jiff::Timestamp = row.at.parse().ok()?;
    if row.slot == 0 {
        return None;
    }
    let dns = row.kind.as_deref() == Some("dns");
    // A name as the allowlist compares it, so one name is one row of history
    // however a client spelled it (`Example.COM.`).
    let asked = row.host.trim_end_matches('.').to_ascii_lowercase();
    let (kind, method, host, port) = if dns {
        ("dns", row.transport.as_str(), row.name.as_str(), 53)
    } else {
        ("request", row.method.as_str(), asked.as_str(), row.port)
    };
    Some(Stored {
        slot: i32::from(row.slot),
        at_seconds: at.as_millisecond() as f64 / 1000.0,
        kind,
        method: clean(method, MAX_METHOD),
        host: clean(host, MAX_HOST),
        port: i32::from(port),
        status: i32::try_from(row.status).unwrap_or(i32::MAX),
        up: i64::try_from(row.up).unwrap_or(i64::MAX),
        down: i64::try_from(row.down).unwrap_or(i64::MAX),
        ms: i64::try_from(row.ms).unwrap_or(i64::MAX),
        denied: row
            .denied
            .as_deref()
            .map(|reason| clean(reason, MAX_REASON)),
    })
}

/// The machine a slot belongs to at this read.
#[derive(Clone, Copy, Debug)]
struct Owner {
    machine: Uuid,
    team: Uuid,
    person: Option<Uuid>,
    created_at: f64,
}

impl Owner {
    /// This owner, if a line written at `at` can be its machine's. Slots are
    /// reused as soon as a machine is deleted and the log can be read hours
    /// later: a line older than the machine belongs to someone else, and is
    /// stored with no owner rather than the wrong one.
    fn of_line(self, at: f64) -> Option<Self> {
        (at >= self.created_at).then_some(self)
    }
}

/// One kind of refusal: the machine, the name asked for, and why.
type DenialKey = (Option<Uuid>, String, String);

/// The denials of one read: each kind's team and how many times it happened.
#[derive(Default)]
struct Denials {
    groups: BTreeMap<DenialKey, (Option<Uuid>, u64)>,
    dropped: u64,
}

impl Denials {
    fn add(&mut self, owner: Option<Owner>, host: &str, reason: &str) {
        if !JOURNALED.contains(&reason) {
            return;
        }
        let key = (owner.map(|o| o.machine), host.to_owned(), reason.to_owned());
        if let Some((_, count)) = self.groups.get_mut(&key) {
            *count += 1;
        } else if self.groups.len() < MAX_DENIALS {
            self.groups.insert(key, (owner.map(|o| o.team), 1));
        } else {
            self.dropped += 1;
        }
    }
}

impl<R: HostRpc> Control<R> {
    /// Removes egress rows past their retention, a bounded batch at a time.
    /// Returns how many went.
    ///
    /// # Errors
    /// A database failure; the next tick tries again.
    pub async fn prune_egress(&self) -> Result<u64> {
        let client = self.pool.get().await?;
        let mut removed = 0;
        for (kind, days) in [("request", KEEP_REQUEST_DAYS), ("dns", KEEP_DNS_DAYS)] {
            removed += client
                .execute(
                    "DELETE FROM egress_requests WHERE id IN (
                       SELECT id FROM egress_requests
                        WHERE at < clock_timestamp() - make_interval(days => $2)
                          AND kind = $1
                        LIMIT $3)",
                    &[&kind, &days, &PRUNE_BATCH],
                )
                .await?;
        }
        Ok(removed)
    }

    /// Brings in what `host`'s request log has new, up to [`MAX_READS`] reads.
    ///
    /// # Errors
    /// A host that cannot be read, or a database failure. Lines already
    /// committed stay committed; the next tick continues from the cursor.
    pub async fn ingest_egress(&self, host: &Host) -> Result<Ingested> {
        let mut total = Ingested::default();
        let mut reported = None;
        let mut failed = None;
        for _ in 0..MAX_READS {
            match self.ingest_read(host).await {
                Ok(done) => {
                    total.rows += done.rows;
                    total.skipped += done.skipped;
                    reported = reported.or(done.reported);
                    if !done.more {
                        break;
                    }
                }
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        // Once per tick, and apart from the log: traffic is recorded whether or
        // not policy could be sent, and policy is sent whether or not the log
        // could be read to its end.
        if let Some(reported) = reported
            && let Err(error) = self.sync_approved(host, reported.as_deref()).await
        {
            total.approved_error = Some(error.to_string());
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(total),
        }
    }

    async fn ingest_read(&self, host: &Host) -> Result<ReadDone> {
        let client = self.pool.get().await?;
        let cursor = client
            .query_opt(
                "SELECT file_name, file_identity, byte_offset
                   FROM egress_log_cursors WHERE host_id = $1",
                &[&host.id],
            )
            .await?;
        drop(client);
        let (file, known, from): (Option<String>, Option<String>, i64) =
            cursor.as_ref().map_or((None, None, 0), |row| {
                (Some(row.get(0)), Some(row.get(1)), row.get(2))
            });
        let request = json!({"op": "egress_log", "file": file, "from": from});
        let reply = match self.rpc.call(host, &request).await {
            Ok(reply) => reply,
            // A host from before this op: treated as a host without egress.
            Err(Error::Host(message)) if message.contains("unknown variant") => {
                return Ok(ReadDone::default());
            }
            Err(error) => return Err(error),
        };
        let read: LogRead = serde_json::from_value(reply)
            .map_err(|e| Error::Host(format!("an egress log reply that cannot be read: {e}")))?;
        let reported = read.enabled.then(|| read.allow_digest.clone());
        let (true, Some(name), Some(identity)) = (read.enabled, &read.file, &read.identity) else {
            return Ok(ReadDone {
                reported,
                ..ReadDone::default()
            });
        };
        // The same name with another first line is a new file: start it again.
        // The unique key is by identity, so nothing it held is lost or doubled.
        if file.as_deref() == Some(name.as_str())
            && known.as_deref() != Some(identity.as_str())
            && from > 0
        {
            self.move_cursor(host, name, identity, 0).await?;
            return Ok(ReadDone {
                more: true,
                reported,
                ..ReadDone::default()
            });
        }
        let (rows, skipped) = self.store_read(host, &read, name, identity).await?;
        // A finished day moves on to the next one, from its start.
        let more = read.more;
        if let Some(next_file) = &read.next_file {
            self.move_cursor(host, next_file, "", 0).await?;
        }
        Ok(ReadDone {
            rows,
            skipped,
            more,
            reported,
        })
    }

    /// Points `host`'s cursor at `file`. An empty identity means not yet known.
    async fn move_cursor(
        &self,
        host: &Host,
        file: &str,
        identity: &str,
        offset: i64,
    ) -> Result<()> {
        let client = self.pool.get().await?;
        write_cursor(&*client, host.id, file, identity, offset).await
    }

    /// One read's rows, its events and its cursor, in one transaction.
    async fn store_read(
        &self,
        host: &Host,
        read: &LogRead,
        name: &str,
        identity: &str,
    ) -> Result<(u64, u64)> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let owners = owners(&tx, host.id, &read.slots).await?;
        let (mut rows, mut skipped) = (0, 0);
        let mut denials = Denials::default();
        for line in &read.lines {
            let Some(row) = parse_row(&line.text) else {
                skipped += 1;
                continue;
            };
            let owner = owners
                .get(&(row.slot as u16))
                .and_then(|owner| owner.of_line(row.at_seconds));
            let inserted = tx
                .execute(
                    "INSERT INTO egress_requests
                        (host_id, slot, machine_id, team_id, person_id, at, kind, method, host,
                         port, status, bytes_up, bytes_down, ms, denied_reason,
                         file_identity, byte_offset)
                     VALUES ($1, $2, $3, $4, $5, to_timestamp($6), $7, $8, $9,
                             $10, $11, $12, $13, $14, $15, $16, $17)
                     ON CONFLICT (host_id, file_identity, byte_offset) DO NOTHING",
                    &[
                        &host.id,
                        &row.slot,
                        &owner.map(|o| o.machine),
                        &owner.map(|o| o.team),
                        &owner.and_then(|o| o.person),
                        &row.at_seconds,
                        &row.kind,
                        &row.method,
                        &row.host,
                        &row.port,
                        &row.status,
                        &row.up,
                        &row.down,
                        &row.ms,
                        &row.denied,
                        &identity,
                        &line.offset,
                    ],
                )
                .await?;
            rows += inserted;
            if inserted == 1
                && let Some(reason) = &row.denied
            {
                denials.add(owner, &row.host, reason);
            }
        }
        write_cursor(&tx, host.id, name, identity, read.next).await?;
        record_denials(&tx, host.id, &denials).await?;
        tx.commit().await?;
        Ok((rows, skipped))
    }
}

async fn write_cursor(
    client: &impl GenericClient,
    host: Uuid,
    file: &str,
    identity: &str,
    offset: i64,
) -> Result<()> {
    client
        .execute(
            "INSERT INTO egress_log_cursors (host_id, file_name, file_identity, byte_offset)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (host_id) DO UPDATE
               SET file_name = $2, file_identity = $3, byte_offset = $4,
                   advanced_at = clock_timestamp()",
            &[&host, &file, &identity, &offset],
        )
        .await?;
    Ok(())
}

/// Whose each slot is, from the host's names for its machines.
async fn owners(
    client: &impl GenericClient,
    host: Uuid,
    slots: &BTreeMap<u16, String>,
) -> Result<HashMap<u16, Owner>> {
    let names: Vec<&str> = slots.values().map(String::as_str).collect();
    let rows = client
        .query(
            "SELECT host_machine_name, id, team_id, created_by,
                    extract(epoch FROM created_at)::float8
               FROM machines
              WHERE host_id = $1 AND host_machine_name = ANY($2)",
            &[&host, &names],
        )
        .await?;
    let by_name: HashMap<String, Owner> = rows
        .iter()
        .map(|row| {
            (
                row.get(0),
                Owner {
                    machine: row.get(1),
                    team: row.get(2),
                    person: row.get(3),
                    created_at: row.get(4),
                },
            )
        })
        .collect();
    Ok(slots
        .iter()
        .filter_map(|(slot, name)| by_name.get(name).map(|owner| (*slot, *owner)))
        .collect())
}

/// One audit row per denial group, and a papercut for a name the allowlist
/// lacks, which is the one denial an operator can act on. Audit rows go last:
/// each takes the chain head's lock until this transaction ends.
async fn record_denials(client: &impl GenericClient, host: Uuid, denials: &Denials) -> Result<()> {
    for ((machine, name, reason), (team, count)) in &denials.groups {
        if let (Some(team), "allowlist") = (team, reason.as_str()) {
            let summary = format!("Egress refused {name}: it is not on the allowlist");
            let detail = format!(
                "{count} refused. An operator can add it to {CONFIG_FILE}; until then this machine cannot reach it."
            );
            papercuts::record(
                client,
                papercuts::Sighting {
                    team: *team,
                    machine: *machine,
                    thread: None,
                    seq: None,
                    kind: "egress",
                    category: "access",
                    summary: &summary,
                    detail: &detail,
                    by_agent: false,
                },
            )
            .await?;
        }
    }
    for ((machine, name, reason), (team, count)) in &denials.groups {
        audit::record(
            client,
            Event {
                actor: &Principal::System,
                action: "egress.denied",
                outcome: Outcome::Denied,
                team: *team,
                machine: *machine,
                host: Some(host),
                detail: json!({"name": name, "reason": reason, "count": count}),
            },
        )
        .await?;
    }
    if denials.dropped > 0 {
        audit::record(
            client,
            Event {
                actor: &Principal::System,
                action: "egress.denied",
                outcome: Outcome::Denied,
                team: None,
                machine: None,
                host: Some(host),
                detail: json!({"more_denials_in_this_read": denials.dropped}),
            },
        )
        .await?;
    }
    Ok(())
}

/// SHA-256 of the names, sorted and one per line. hearth-host computes the same
/// (`crates/hearth-host/src/host/egress_log.rs`).
#[must_use]
pub fn names_digest(names: &[String]) -> String {
    let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    Sha256::digest(sorted.join("\n").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `name`, lower-cased, when it is one exact host name: at least two labels and
/// not an address. No wildcard can pass, which keeps an approval to the one
/// name someone looked at.
fn exact_name(name: &str) -> Result<String> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels = || name.split('.');
    let exact = name.len() <= 253
        && labels().count() >= 2
        && labels().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && !labels().all(|label| label.bytes().all(|b| b.is_ascii_digit()));
    if exact {
        Ok(name)
    } else {
        Err(Error::Invalid("that is not one exact host name".into()))
    }
}

async fn approved_names(client: &impl GenericClient, host: Uuid) -> Result<Vec<String>> {
    Ok(client
        .query(
            "SELECT name FROM egress_allowed_names WHERE host_id = $1 ORDER BY name",
            &[&host],
        )
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

/// Someone's question about a refused name, as they and the operator see it.
#[derive(Debug, Serialize, PartialEq)]
pub struct AllowRequest {
    pub id: Uuid,
    pub name: String,
    /// `pending`, `allowed` or `refused`.
    pub state: String,
}

/// A decision or removal, and whether the host has it yet. When it does not,
/// the next tick sends the list again.
#[derive(Debug, Serialize, PartialEq)]
pub struct AllowOutcome {
    pub state: String,
    pub applied: bool,
}

/// One open question, for the operator.
#[derive(Debug, Serialize, PartialEq)]
pub struct PendingAllow {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub team: String,
    pub machine: Option<String>,
    pub requested_by: Option<String>,
    pub requested_at_unix: f64,
}

/// One name allowed through this path, for the operator.
#[derive(Debug, Serialize, PartialEq)]
pub struct AllowedName {
    pub host_id: Uuid,
    pub host: String,
    pub name: String,
    pub approved_by: Option<String>,
    pub approved_at_unix: f64,
}

/// What the operator's page shows.
#[derive(Debug, Serialize, PartialEq)]
pub struct AllowOverview {
    pub pending: Vec<PendingAllow>,
    pub allowed: Vec<AllowedName>,
}

impl<R: HostRpc> Control<R> {
    /// Asks for `name` to be allowed on `machine`'s host. Only a name this
    /// machine was actually refused can be asked for, so the question is always
    /// about something that happened. Asking again changes nothing.
    ///
    /// # Errors
    /// [`Error::Invalid`] for a name that is not one exact host name, and
    /// [`Error::NotFound`] when this machine was not refused it.
    pub async fn ask_to_allow(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        name: &str,
    ) -> Result<AllowRequest> {
        let (record, _, target) = self
            .machine_for(who, team, machine, Action::ViewMachine)
            .await?;
        let name = exact_name(name)?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let refused: bool = tx
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM egress_requests
                                 WHERE machine_id = $1 AND lower(host) = $2
                                   AND denied_reason = 'allowlist')",
                &[&record.id, &name],
            )
            .await?
            .get(0);
        if !refused {
            return Err(Error::NotFound(format!(
                "{} was not refused {name}",
                record.name
            )));
        }
        let allowed: bool = tx
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM egress_allowed_names
                                 WHERE host_id = $1 AND name = $2)",
                &[&record.host_id, &name],
            )
            .await?
            .get(0);
        if allowed {
            return Err(Error::Conflict(format!("{name} is already allowed")));
        }
        let asked_by = match who {
            Principal::User { id, .. } => Some(*id),
            _ => None,
        };
        let inserted = tx
            .query_opt(
                "INSERT INTO egress_allow_requests
                    (id, host_id, team_id, machine_id, name, requested_by)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (host_id, name) WHERE state = 'pending' DO NOTHING
                 RETURNING id",
                &[
                    &Uuid::new_v4(),
                    &record.host_id,
                    &record.team_id,
                    &record.id,
                    &name,
                    &asked_by,
                ],
            )
            .await?;
        let Some(row) = inserted else {
            let existing: Uuid = tx
                .query_one(
                    "SELECT id FROM egress_allow_requests
                      WHERE host_id = $1 AND name = $2 AND state = 'pending'",
                    &[&record.host_id, &name],
                )
                .await?
                .get(0);
            return Ok(AllowRequest {
                id: existing,
                name,
                state: "pending".into(),
            });
        };
        let id: Uuid = row.get(0);
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "egress.allow.requested",
                outcome: Outcome::Ok,
                team: target.team,
                machine: target.machine,
                host: Some(record.host_id),
                detail: json!({"name": name, "request": id}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(AllowRequest {
            id,
            name,
            state: "pending".into(),
        })
    }

    /// Decides a question. Allowing puts the name on its host's list.
    ///
    /// # Errors
    /// [`Error::Denied`] for anyone but an instance admin, [`Error::Conflict`]
    /// for a question already decided or a list already full.
    pub async fn decide_allow(
        &self,
        who: &Principal,
        id: Uuid,
        allow: bool,
    ) -> Result<AllowOutcome> {
        if allow {
            who.require_browser("Allowing a network destination")?;
        }
        self.require(who, Action::ManageEgress, Target::default())
            .await?;
        let decider = match who {
            Principal::User { id, .. } => Some(*id),
            _ => None,
        };
        let state = if allow { "allowed" } else { "refused" };
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT host_id, team_id, machine_id, name, state
                   FROM egress_allow_requests WHERE id = $1 FOR UPDATE",
                &[&id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("no such request".into()))?;
        let host_id: Uuid = row.get(0);
        let name: String = row.get(3);
        if row.get::<_, String>(4) != "pending" {
            return Err(Error::Conflict(format!("{name} was already decided")));
        }
        tx.execute(
            "UPDATE egress_allow_requests
                SET state = $2, decided_by = $3, decided_at = clock_timestamp()
              WHERE id = $1",
            &[&id, &state, &decider],
        )
        .await?;
        if allow {
            let mut names = approved_names(&tx, host_id).await?;
            names.push(name.clone());
            let bytes = names.iter().map(|n| n.len() + 3).sum::<usize>();
            if names.len() > MAX_APPROVED || bytes > MAX_APPROVED_BYTES {
                return Err(Error::Conflict(format!(
                    "this host's approved list is full; add {name} to {CONFIG_FILE} instead"
                )));
            }
            tx.execute(
                "INSERT INTO egress_allowed_names (host_id, name, approved_by)
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                &[&host_id, &name, &decider],
            )
            .await?;
        }
        audit::record(
            &tx,
            Event {
                actor: who,
                action: if allow {
                    "egress.allow.approved"
                } else {
                    "egress.allow.refused"
                },
                outcome: Outcome::Ok,
                team: Some(row.get(1)),
                machine: Some(row.get(2)),
                host: Some(host_id),
                detail: json!({"name": name, "request": id}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        let applied = allow && self.push_approved(host_id).await;
        Ok(AllowOutcome {
            state: state.into(),
            applied,
        })
    }

    /// Takes a name off its host's list. New requests are refused and open
    /// tunnels to it end as soon as the host has the new list.
    ///
    /// # Errors
    /// [`Error::Denied`] for anyone but an instance admin, [`Error::NotFound`]
    /// for a name this path did not allow.
    pub async fn remove_allowed(
        &self,
        who: &Principal,
        host: Uuid,
        name: &str,
    ) -> Result<AllowOutcome> {
        self.require(who, Action::ManageEgress, Target::default())
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let removed = tx
            .execute(
                "DELETE FROM egress_allowed_names WHERE host_id = $1 AND name = $2",
                &[&host, &name],
            )
            .await?;
        if removed == 0 {
            return Err(Error::NotFound(format!(
                "{name} is not on that host's list"
            )));
        }
        audit::record(
            &tx,
            Event {
                actor: who,
                action: "egress.allow.removed",
                outcome: Outcome::Ok,
                team: None,
                machine: None,
                host: Some(host),
                detail: json!({"name": name}),
            },
        )
        .await?;
        tx.commit().await?;
        drop(client);
        let applied = self.push_approved(host).await;
        Ok(AllowOutcome {
            state: "removed".into(),
            applied,
        })
    }

    /// The operator's page: open questions and the names allowed so far.
    ///
    /// # Errors
    /// [`Error::Denied`] for anyone but an instance admin.
    pub async fn allow_overview(&self, who: &Principal) -> Result<AllowOverview> {
        self.require(who, Action::ManageEgress, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let pending = client
            .query(
                "SELECT r.id, r.name, h.name, t.slug, m.name, coalesce(u.email, u.display_name),
                        extract(epoch FROM r.requested_at)::float8
                   FROM egress_allow_requests r
                   JOIN hosts h ON h.id = r.host_id
                   JOIN teams t ON t.id = r.team_id
                   LEFT JOIN machines m ON m.id = r.machine_id
                   LEFT JOIN users u ON u.id = r.requested_by
                  WHERE r.state = 'pending'
                  ORDER BY r.requested_at",
                &[],
            )
            .await?
            .iter()
            .map(|row| PendingAllow {
                id: row.get(0),
                name: row.get(1),
                host: row.get(2),
                team: row.get(3),
                machine: row.get(4),
                requested_by: row.get(5),
                requested_at_unix: row.get(6),
            })
            .collect();
        let allowed = client
            .query(
                "SELECT a.host_id, h.name, a.name, coalesce(u.email, u.display_name),
                        extract(epoch FROM a.approved_at)::float8
                   FROM egress_allowed_names a
                   JOIN hosts h ON h.id = a.host_id
                   LEFT JOIN users u ON u.id = a.approved_by
                  ORDER BY h.name, a.name",
                &[],
            )
            .await?
            .iter()
            .map(|row| AllowedName {
                host_id: row.get(0),
                host: row.get(1),
                name: row.get(2),
                approved_by: row.get(3),
                approved_at_unix: row.get(4),
            })
            .collect();
        Ok(AllowOverview { pending, allowed })
    }

    /// Sends `host` its whole approved list. A failure is not the decision's
    /// failure: it is recorded, and the next tick sends it again.
    async fn push_approved(&self, host: Uuid) -> bool {
        let pushed = async {
            let client = self.pool.get().await?;
            let host = registry::host_by_id(&*client, host)
                .await?
                .ok_or_else(|| Error::NotFound("no such host".into()))?;
            let names = approved_names(&*client, host.id).await?;
            drop(client);
            self.send_approved(&host, &names).await
        };
        match pushed.await {
            Ok(applied) => applied,
            Err(error) => {
                eprintln!("hearth-control: approved names not sent yet: {error}");
                false
            }
        }
    }

    async fn send_approved(&self, host: &Host, names: &[String]) -> Result<bool> {
        let reply = self
            .rpc
            .call(host, &json!({"op": "egress_allow", "names": names}))
            .await?;
        Ok(reply["enabled"] == true && reply["digest"] == names_digest(names).as_str())
    }

    /// Sends the list when the host's copy differs from the truth.
    async fn sync_approved(&self, host: &Host, reported: Option<&str>) -> Result<()> {
        let client = self.pool.get().await?;
        let names = approved_names(&*client, host.id).await?;
        drop(client);
        if reported != Some(names_digest(&names).as_str()) {
            self.send_approved(host, &names).await?;
        }
        Ok(())
    }
}

/// Where the names `machine` was refused stand on its host: `pending`,
/// `allowed`, or `refused` when the newest answer was no. Only those names: a
/// host is shared, and what another team asked for is not this team's to see.
pub async fn allow_states(
    client: &impl GenericClient,
    machine: Uuid,
    host: Uuid,
) -> Result<BTreeMap<String, String>> {
    const REFUSED_HERE: &str = "SELECT lower(host) FROM egress_requests
                                 WHERE machine_id = $2 AND denied_reason = 'allowlist'";
    let mut states: BTreeMap<String, String> = client
        .query(
            &format!(
                "SELECT DISTINCT ON (name) name, state FROM egress_allow_requests
                  WHERE host_id = $1 AND name IN ({REFUSED_HERE})
                  ORDER BY name, requested_at DESC"
            ),
            &[&host, &machine],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    // A name since removed from the list is not allowed, whatever was decided.
    states.retain(|_, state| state != "allowed");
    let allowed = client
        .query(
            &format!(
                "SELECT name FROM egress_allowed_names
                  WHERE host_id = $1 AND name IN ({REFUSED_HERE})"
            ),
            &[&host, &machine],
        )
        .await?;
    for row in &allowed {
        states.insert(row.get(0), "allowed".into());
    }
    Ok(states)
}

/// One row of a machine's "Recent outbound" list.
#[derive(Debug, Serialize, PartialEq)]
pub struct OutboundRow {
    pub at_unix: f64,
    pub kind: String,
    pub method: String,
    pub host: String,
    pub port: i32,
    pub status: i32,
    pub bytes_up: i64,
    pub bytes_down: i64,
    pub ms: i64,
    pub denied: Option<String>,
}

/// A machine's newest egress rows. DNS lookups only when not `denied_only`:
/// a refused request is what a person came to see.
pub async fn recent_outbound(
    client: &impl GenericClient,
    machine: Uuid,
    denied_only: bool,
    limit: i64,
) -> Result<Vec<OutboundRow>> {
    let rows = client
        .query(
            "SELECT extract(epoch FROM at)::float8, kind, method, host, port, status,
                    bytes_up, bytes_down, ms, denied_reason
               FROM egress_requests
              WHERE machine_id = $1 AND (NOT $2 OR denied_reason IS NOT NULL)
              ORDER BY at DESC, id DESC
              LIMIT $3",
            &[&machine, &denied_only, &limit],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| OutboundRow {
            at_unix: row.get(0),
            kind: row.get(1),
            method: row.get(2),
            host: row.get(3),
            port: row.get(4),
            status: row.get(5),
            bytes_up: row.get(6),
            bytes_down: row.get(7),
            ms: row.get(8),
            denied: row.get(9),
        })
        .collect())
}

/// `Value` for the HTTP route's body.
#[must_use]
pub fn outbound_body(rows: &[OutboundRow], asks: &BTreeMap<String, String>) -> Value {
    json!({ "requests": rows, "allow_states": asks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_is_the_one_the_host_computes() {
        // The same vector is in hearth-host's tests; they have no shared crate.
        assert_eq!(
            names_digest(&["b.example.com".to_owned(), "a.example.com".to_owned()]),
            "5c62fcb445599f5fea7370ae9f2be19b421ada96381eb706c0a5b19d625bd172"
        );
    }

    #[test]
    fn only_one_exact_host_name_can_be_asked_for() {
        assert_eq!(exact_name(" API.Example.com. ").unwrap(), "api.example.com");
        for bad in [
            "*.example.com",
            "example",
            "93.184.216.34",
            "::1",
            "a b.com",
            "",
            "a..b.com",
        ] {
            assert!(exact_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn both_log_shapes_become_rows() {
        let proxy = parse_row(
            r#"{"at":"2026-11-02T21:04:11.882Z","slot":7,"method":"CONNECT","host":"github.com","port":443,"status":200,"up":812,"down":42118,"ms":412}"#,
        )
        .unwrap();
        assert_eq!(proxy.kind, "request");
        assert_eq!((proxy.host.as_str(), proxy.port), ("github.com", 443));
        assert_eq!((proxy.up, proxy.down, proxy.ms), (812, 42118, 412));
        assert_eq!(proxy.denied, None);

        let dns = parse_row(
            r#"{"at":"2026-11-02T21:04:11.882Z","kind":"dns","slot":7,"transport":"udp","name":"crates.io","status":0,"ms":3,"denied":"dns_rate"}"#,
        )
        .unwrap();
        assert_eq!(dns.kind, "dns");
        assert_eq!(
            (dns.method.as_str(), dns.host.as_str(), dns.port),
            ("udp", "crates.io", 53)
        );
        assert_eq!(dns.denied.as_deref(), Some("dns_rate"));
    }

    #[test]
    fn what_is_not_a_row_is_refused_and_what_a_guest_chose_is_made_safe() {
        for text in [
            "",
            "not json",
            "{}",
            r#"{"at":"yesterday","slot":1,"status":0}"#,
            r#"{"at":"2026-11-02T21:04:11.882Z","slot":0,"status":0}"#,
        ] {
            assert_eq!(parse_row(text), None, "{text:?}");
        }
        let long = "a".repeat(5000);
        let text = format!(
            r#"{{"at":"2026-11-02T21:04:11.882Z","slot":1,"method":"GET","host":"x\u0000{long}","port":80,"status":99999999999}}"#
        );
        let row = parse_row(&text).unwrap();
        assert!(!row.host.contains('\0'));
        assert_eq!(row.host.len(), MAX_HOST);
        assert_eq!(row.status, i32::MAX);
    }
}
