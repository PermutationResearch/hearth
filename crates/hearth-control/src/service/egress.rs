//! Guest egress, on the control plane (docs/plans/guest-egress.md): each host's
//! request log comes in beside the usage sample, one bounded read at a time,
//! and a read's rows and its cursor commit together. A crash re-reads the
//! lines; the unique key on file and offset drops what was already stored.
//!
//! A request is a row. A denial is also an event: an audit row, and for a name
//! not on the allowlist a papercut naming the operator's config file. Both come
//! only from rows this read actually inserted, so a re-read repeats neither.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::Control;
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::Host;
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
/// What the operator edits; a denial's papercut names it.
const CONFIG_FILE: &str = "/etc/hearth/egress.toml";

/// What one host's log gave up in one tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ingested {
    /// Rows stored.
    pub rows: u64,
    /// Lines that could not be read as a log row, and were skipped.
    pub skipped: u64,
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
    let (kind, method, host, port) = if dns {
        ("dns", row.transport.as_str(), row.name.as_str(), 53)
    } else {
        ("request", row.method.as_str(), row.host.as_str(), row.port)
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

/// The machine a slot belonged to at this read.
#[derive(Clone, Copy, Debug)]
struct Owner {
    machine: Uuid,
    team: Uuid,
    person: Option<Uuid>,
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
    /// Brings in what `host`'s request log has new, up to [`MAX_READS`] reads.
    ///
    /// # Errors
    /// A host that cannot be read, or a database failure. Lines already
    /// committed stay committed; the next tick continues from the cursor.
    pub async fn ingest_egress(&self, host: &Host) -> Result<Ingested> {
        let mut total = Ingested::default();
        for _ in 0..MAX_READS {
            let (rows, skipped, more) = self.ingest_read(host).await?;
            total.rows += rows;
            total.skipped += skipped;
            if !more {
                break;
            }
        }
        Ok(total)
    }

    async fn ingest_read(&self, host: &Host) -> Result<(u64, u64, bool)> {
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
                return Ok((0, 0, false));
            }
            Err(error) => return Err(error),
        };
        let read: LogRead = serde_json::from_value(reply)
            .map_err(|e| Error::Host(format!("an egress log reply that cannot be read: {e}")))?;
        let (true, Some(name), Some(identity)) = (read.enabled, &read.file, &read.identity) else {
            return Ok((0, 0, false));
        };
        // The same name with another first line is a new file: start it again.
        // The unique key is by identity, so nothing it held is lost or doubled.
        if file.as_deref() == Some(name.as_str())
            && known.as_deref() != Some(identity.as_str())
            && from > 0
        {
            self.move_cursor(host, name, identity, 0).await?;
            return Ok((0, 0, true));
        }
        let (rows, skipped) = self.store_read(host, &read, name, identity).await?;
        // A finished day moves on to the next one, from its start.
        let more = read.more;
        if let Some(next_file) = &read.next_file {
            self.move_cursor(host, next_file, "", 0).await?;
        }
        Ok((rows, skipped, more))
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
            let owner = owners.get(&(row.slot as u16)).copied();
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
            "SELECT host_machine_name, id, team_id, created_by FROM machines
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
pub fn outbound_body(rows: &[OutboundRow]) -> Value {
    json!({ "requests": rows })
}

#[cfg(test)]
mod tests {
    use super::*;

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
