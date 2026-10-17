use std::str::FromStr;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use sha2::{Digest, Sha256};
use tokio_postgres::{Client, NoTls};

use crate::{Error, Result};

pub struct Migration {
    pub version: i32,
    pub name: &'static str,
    pub sql: &'static str,
}

impl Migration {
    pub fn sha256(&self) -> String {
        Sha256::digest(self.sql.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "registry",
        sql: include_str!("../migrations/0001_registry.sql"),
    },
    Migration {
        version: 2,
        name: "sessions",
        sql: include_str!("../migrations/0002_sessions.sql"),
    },
    Migration {
        version: 3,
        name: "ssh_certificates",
        sql: include_str!("../migrations/0003_ssh_certificates.sql"),
    },
    Migration {
        version: 4,
        name: "machine_activity",
        sql: include_str!("../migrations/0004_machine_activity.sql"),
    },
    Migration {
        version: 5,
        name: "web_sessions",
        sql: include_str!("../migrations/0005_web_sessions.sql"),
    },
    Migration {
        version: 6,
        name: "threads",
        sql: include_str!("../migrations/0006_threads.sql"),
    },
    Migration {
        version: 7,
        name: "thread_tools",
        sql: include_str!("../migrations/0007_thread_tools.sql"),
    },
    Migration {
        version: 8,
        name: "machine_event_order",
        sql: include_str!("../migrations/0008_machine_event_order.sql"),
    },
    Migration {
        version: 9,
        name: "tasks",
        sql: include_str!("../migrations/0009_tasks.sql"),
    },
    Migration {
        version: 10,
        name: "worktrees",
        sql: include_str!("../migrations/0010_worktrees.sql"),
    },
    Migration {
        version: 11,
        name: "routines",
        sql: include_str!("../migrations/0011_routines.sql"),
    },
    Migration {
        version: 12,
        name: "teammates",
        sql: include_str!("../migrations/0012_teammates.sql"),
    },
    Migration {
        version: 13,
        name: "mentions_notifications",
        sql: include_str!("../migrations/0013_mentions_notifications.sql"),
    },
    Migration {
        version: 14,
        name: "renders",
        sql: include_str!("../migrations/0014_renders.sql"),
    },
];

/// Any key works; it only has to be the same for every control plane process
/// sharing a database.
const MIGRATION_LOCK: i64 = 0x6865_6172_7468;

/// Connection pool. Unix-socket and localhost connections only for now
/// (NoTls); a remote database needs TLS first.
pub fn pool(database_url: &str, max_size: usize) -> Result<Pool> {
    let config = tokio_postgres::Config::from_str(database_url)
        .map_err(|e| Error::Invalid(format!("database_url: {e}")))?;
    let manager = Manager::from_config(
        config,
        NoTls,
        ManagerConfig {
            recycling_method: RecyclingMethod::Fast,
        },
    );
    Pool::builder(manager)
        .max_size(max_size)
        .build()
        .map_err(|e| Error::Internal(format!("database pool: {e}")))
}

/// Refuse to serve against a schema older (or newer) than this binary.
pub async fn check_current(client: &Client) -> Result<()> {
    let latest = MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0);
    let applied: Option<i32> = client
        .query_opt("SELECT max(version) FROM schema_migrations", &[])
        .await
        .map_err(|_| {
            Error::Invalid("the database has no schema; run `hearth-control migrate`".into())
        })?
        .and_then(|row| row.get(0));
    match applied {
        Some(v) if v == latest => Ok(()),
        Some(v) if v > latest => Err(Error::Invalid(format!(
            "the database schema ({v}) is newer than this binary ({latest})"
        ))),
        _ => Err(Error::Invalid(
            "the database schema is behind this binary; run `hearth-control migrate`".into(),
        )),
    }
}

pub async fn migrate(client: &mut Client) -> Result<Vec<i32>> {
    migrate_with(client, MIGRATIONS).await
}

/// Apply pending migrations in one transaction, under an advisory lock so two
/// processes never migrate at once. An applied migration whose text changed,
/// or a database newer than this binary, is an error: both mean the schema
/// is not what this code expects.
pub async fn migrate_with(client: &mut Client, migrations: &[Migration]) -> Result<Vec<i32>> {
    let tx = client.transaction().await?;
    tx.execute("SELECT pg_advisory_xact_lock($1)", &[&MIGRATION_LOCK])
        .await?;
    tx.batch_execute(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version     integer PRIMARY KEY,
            name        text NOT NULL,
            sha256      text NOT NULL,
            applied_at  timestamptz NOT NULL DEFAULT clock_timestamp()
        )",
    )
    .await?;
    let applied: Vec<(i32, String)> = tx
        .query(
            "SELECT version, sha256 FROM schema_migrations ORDER BY version",
            &[],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();

    let known: Vec<i32> = migrations.iter().map(|m| m.version).collect();
    if let Some((version, _)) = applied.iter().find(|(v, _)| !known.contains(v)) {
        return Err(Error::Internal(format!(
            "database has migration {version}, which this binary does not know; it is newer than this code"
        )));
    }

    let mut ran = Vec::new();
    for migration in migrations {
        let digest = migration.sha256();
        match applied.iter().find(|(v, _)| *v == migration.version) {
            Some((_, recorded)) if *recorded == digest => {}
            Some(_) => {
                return Err(Error::Internal(format!(
                    "migration {} ({}) was changed after it was applied; add a new migration instead",
                    migration.version, migration.name
                )));
            }
            None => {
                tx.batch_execute(migration.sql).await?;
                tx.execute(
                    "INSERT INTO schema_migrations (version, name, sha256) VALUES ($1, $2, $3)",
                    &[&migration.version, &migration.name, &digest],
                )
                .await?;
                ran.push(migration.version);
            }
        }
    }
    tx.commit().await?;
    Ok(ran)
}
