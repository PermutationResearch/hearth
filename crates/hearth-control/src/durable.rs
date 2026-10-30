//! pi-durable (spec 5.2): durable workspace and application state on a
//! machine's own disk, owned by a person's Unix account, of which the control
//! plane keeps references only (migration 30), never the contents.
//!
//! - Anyone who may view the machine lists its references, together with the
//!   thread worktrees Hearth recorded there.
//! - Anyone who may log in records their own; a thread's starter may link one
//!   to that thread.
//! - Only the owner checks one: the check logs in as the owner, exactly as the
//!   terminal does, and records what is at the path now (file or directory,
//!   size, and for files up to 256 MiB their SHA-256). It never sees more than
//!   the owner's own permissions allow.
//! - Removing a reference (its owner, or someone who configures the machine)
//!   leaves the files alone.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::audit::Outcome;
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::service::Control;
use crate::terminal::{self, SessionKey};
use crate::threads::Threads;
use crate::{Error, Result};

/// Files larger than this are checked by size only.
pub const HASH_LIMIT_BYTES: u64 = 256 << 20;
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const KINDS: [&str; 4] = ["file", "directory", "agent_data", "artifact"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRef {
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    /// A thread on this machine that the caller started.
    #[serde(default)]
    pub thread: Option<Uuid>,
}

/// An absolute path without `.`/`..` segments, empty segments or control
/// characters, so a reference names exactly one place.
pub fn validate_path(path: &str) -> Result<()> {
    let ok = path.starts_with('/')
        && path.len() <= 4096
        && !path.chars().any(char::is_control)
        && !path.contains("//")
        && path
            .split('/')
            .skip(1)
            .all(|segment| segment != "." && segment != "..")
        && (path == "/" || !path.ends_with('/'));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "{path:?} is not a plain absolute path (no ., .., // or control characters)"
        )))
    }
}

fn row_json(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, Uuid>(0),
        "kind": r.get::<_, String>(1),
        "path": r.get::<_, String>(2),
        "label": r.get::<_, Option<String>>(3),
        "owner": r.get::<_, String>(4),
        "thread": r.get::<_, Option<Uuid>>(5),
        "observed": r.get::<_, Option<String>>(6),
        "size_bytes": r.get::<_, Option<i64>>(7),
        "sha256": r.get::<_, Option<String>>(8),
        "checked_at_unix": r.get::<_, Option<i64>>(9),
        "created_at_unix": r.get::<_, i64>(10),
    })
}

const COLUMNS: &str = "d.id, d.kind, d.path, d.label, u.email, d.thread_id, d.observed, d.size_bytes, d.sha256,
                       extract(epoch FROM d.checked_at)::bigint, extract(epoch FROM d.created_at)::bigint";

/// The machine's references, and the thread worktrees in place on it.
pub async fn list<R: HostRpc>(
    control: &Control<R>,
    who: &Principal,
    team: &str,
    machine: &str,
) -> Result<Value> {
    let (m, _, _) = control
        .machine_for(who, team, machine, Action::ViewMachine)
        .await?;
    let client = control.pool.get().await?;
    let refs: Vec<Value> = client
        .query(
            &format!(
                "SELECT {COLUMNS} FROM durable_refs d JOIN users u ON u.id = d.owner_id
                  WHERE d.machine_id = $1 AND d.removed_at IS NULL ORDER BY d.created_at, d.id"
            ),
            &[&m.id],
        )
        .await?
        .iter()
        .map(row_json)
        .collect();
    let worktrees: Vec<Value> = client
        .query(
            "SELECT w.id, w.path, w.repo, w.branch, w.thread_id, u.email,
                    extract(epoch FROM w.created_at)::bigint
               FROM machine_worktrees w JOIN threads t ON t.id = w.thread_id
               JOIN users u ON u.id = t.started_by
              WHERE w.machine_id = $1 AND w.removed_at IS NULL ORDER BY w.id",
            &[&m.id],
        )
        .await?
        .iter()
        .map(|r| {
            json!({
                "kind": "worktree",
                "worktree": r.get::<_, i64>(0),
                "path": r.get::<_, String>(1),
                "repo": r.get::<_, String>(2),
                "branch": r.get::<_, String>(3),
                "thread": r.get::<_, Uuid>(4),
                "owner": r.get::<_, String>(5),
                "created_at_unix": r.get::<_, i64>(6),
            })
        })
        .collect();
    Ok(json!({"references": refs, "worktrees": worktrees}))
}

/// Record a reference to the caller's own state on the machine.
pub async fn record<R: HostRpc>(
    control: &Control<R>,
    who: &Principal,
    team: &str,
    machine: &str,
    new: &NewRef,
) -> Result<Value> {
    validate_path(&new.path)?;
    if !KINDS.contains(&new.kind.as_str()) {
        return Err(Error::Invalid(format!(
            "kind must be one of {}",
            KINDS.join(", ")
        )));
    }
    if let Some(label) = &new.label
        && (label.is_empty() || label.chars().count() > 200 || label.chars().any(char::is_control))
    {
        return Err(Error::Invalid(
            "label: 1 to 200 printable characters".into(),
        ));
    }
    let owner = who
        .user_id()
        .ok_or_else(|| Error::Denied("only people own durable state".into()))?;
    let (m, _, target) = control.machine_for(who, team, machine, Action::Ssh).await?;
    let mut client = control.pool.get().await?;
    let tx = client.transaction().await?;
    if let Some(thread) = new.thread {
        let mine = tx
            .query_opt(
                "SELECT 1 FROM threads WHERE id = $1 AND machine_id = $2 AND started_by = $3",
                &[&thread, &m.id, &owner],
            )
            .await?;
        if mine.is_none() {
            return Err(Error::Invalid(
                "thread: one of your threads on this machine".into(),
            ));
        }
    }
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO durable_refs (id, machine_id, team_id, owner_id, thread_id, kind, path, label)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[
            &id,
            &m.id,
            &m.team_id,
            &owner,
            &new.thread,
            &new.kind,
            &new.path,
            &new.label,
        ],
    )
    .await
    .map_err(|e| {
        if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) {
            Error::Conflict(format!("you already have a reference to {}", new.path))
        } else {
            e.into()
        }
    })?;
    control
        .audit_in(
            &tx,
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"durable": "record", "id": id, "path": new.path, "kind": new.kind}),
        )
        .await?;
    let row = tx
        .query_one(
            &format!("SELECT {COLUMNS} FROM durable_refs d JOIN users u ON u.id = d.owner_id WHERE d.id = $1"),
            &[&id],
        )
        .await?;
    tx.commit().await?;
    Ok(row_json(&row))
}

/// What the owner's login finds at the path now. Wakes a stopped machine.
pub async fn check<R: HostRpc + 'static>(
    control: &Control<R>,
    threads: &Threads,
    who: &Principal,
    team: &str,
    machine: &str,
    id: Uuid,
) -> Result<Value> {
    let (m, _, target) = control.machine_for(who, team, machine, Action::Ssh).await?;
    let client = control.pool.get().await?;
    let row = client
        .query_opt(
            "SELECT owner_id, path FROM durable_refs
              WHERE id = $1 AND machine_id = $2 AND removed_at IS NULL",
            &[&id, &m.id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no durable reference {id}")))?;
    let owner: Uuid = row.get(0);
    let path: String = row.get(1);
    if who.user_id() != Some(owner) {
        return Err(Error::Denied(
            "only its owner checks a reference: the check logs in as them".into(),
        ));
    }
    let ticket = control.open_tunnel(who, team, machine).await?;
    let key = SessionKey::generate().await?;
    let note = format!("durable={id}");
    let issued = control
        .issue_noted_certificate(who, team, machine, &key.public_key, &note)
        .await;
    let issued = match issued {
        Ok(issued) => issued,
        Err(err) => {
            ticket.close().await;
            return Err(err);
        }
    };
    let login = threads.login_target(
        ticket.guest_addr,
        &issued.login,
        issued.host_key.as_deref().unwrap_or_default(),
    );
    let script = format!(
        r#"p=$1
if [ -L "$p" ] && [ ! -e "$p" ]; then echo missing; exit 0; fi
if [ -d "$p" ]; then echo directory; exit 0; fi
if [ -f "$p" ]; then
  size=$(stat -L -c %s -- "$p") || exit 3
  if [ "$size" -le {HASH_LIMIT_BYTES} ]; then
    sum=$(sha256sum < "$p") || exit 3
    sum=${{sum%% *}}
  fi
  echo "file $size $sum"; exit 0
fi
if [ -e "$p" ]; then echo other; exit 0; fi
echo missing"#
    );
    let output = terminal::run(
        &login,
        key,
        &issued.certificate,
        &["sh", "-c", &script, "sh", &path],
        CHECK_TIMEOUT,
    )
    .await;
    ticket.close().await;
    let output = output?;
    if !output.status.success() {
        return Err(Error::Host(format!(
            "the check on {team}/{machine} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let words: Vec<&str> = stdout.split_whitespace().collect();
    let (observed, size, sha): (&str, Option<i64>, Option<String>) = match words.as_slice() {
        ["file", size]
            if size
                .parse::<u64>()
                .is_ok_and(|n| n > HASH_LIMIT_BYTES && i64::try_from(n).is_ok()) =>
        {
            ("file", size.parse().ok(), None)
        }
        ["file", size, sum]
            if size
                .parse::<i64>()
                .is_ok_and(|n| (0..=HASH_LIMIT_BYTES as i64).contains(&n))
                && sum.len() == 64
                && sum.chars().all(|c| c.is_ascii_hexdigit()) =>
        {
            ("file", size.parse().ok(), Some(sum.to_ascii_lowercase()))
        }
        [kind @ ("directory" | "other" | "missing")] => (*kind, None, None),
        _ => {
            return Err(Error::Host(format!(
                "unexpected answer from the check: {:?}",
                stdout.trim()
            )));
        }
    };
    let row = client
        .query_one(
            &format!(
                "WITH updated AS (
                   UPDATE durable_refs SET observed = $2, size_bytes = $3, sha256 = $4, checked_at = clock_timestamp()
                    WHERE id = $1 RETURNING *)
                 SELECT {COLUMNS} FROM updated d JOIN users u ON u.id = d.owner_id"
            ),
            &[&id, &observed, &size, &sha],
        )
        .await?;
    control
        .audit(
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"durable": "check", "id": id, "observed": observed}),
        )
        .await?;
    Ok(row_json(&row))
}

/// Forget a reference; the files stay. Its owner, or anyone who configures
/// the machine.
pub async fn remove<R: HostRpc>(
    control: &Control<R>,
    who: &Principal,
    team: &str,
    machine: &str,
    id: Uuid,
) -> Result<()> {
    let user = who
        .user_id()
        .ok_or_else(|| Error::Denied("only people remove durable references".into()))?;
    let (m, _, target) = control
        .machine_for(who, team, machine, Action::ViewMachine)
        .await?;
    let client = control.pool.get().await?;
    let owner: Uuid = client
        .query_opt(
            "SELECT owner_id FROM durable_refs WHERE id = $1 AND machine_id = $2 AND removed_at IS NULL",
            &[&id, &m.id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no durable reference {id}")))?
        .get(0);
    if owner != user {
        control
            .machine_for(who, team, machine, Action::Configure)
            .await?;
    }
    client
        .execute(
            "UPDATE durable_refs SET removed_at = clock_timestamp(), removed_by = $2
              WHERE id = $1 AND removed_at IS NULL",
            &[&id, &user],
        )
        .await?;
    control
        .audit(
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"durable": "remove", "id": id}),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::validate_path;

    #[test]
    fn a_reference_names_exactly_one_place() {
        for good in ["/home/alice/project", "/srv/data/model.bin", "/"] {
            assert!(validate_path(good).is_ok(), "{good}");
        }
        for bad in [
            "relative/path",
            "/home/alice/../root",
            "/home/./alice",
            "/home//alice",
            "/home/alice/",
            "/home/al\nice",
            "",
        ] {
            assert!(validate_path(bad).is_err(), "{bad:?}");
        }
    }
}
