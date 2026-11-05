use std::str::FromStr;

use deadpool_postgres::{
    ClientWrapper, Hook, HookError, Manager, ManagerConfig, Pool, RecyclingMethod,
};
use sha2::{Digest, Sha256};
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, NoTls, Row};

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
    Migration {
        version: 15,
        name: "people_accounts",
        sql: include_str!("../migrations/0015_people_accounts.sql"),
    },
    Migration {
        version: 16,
        name: "legacy_root_threads",
        sql: include_str!("../migrations/0016_legacy_root_threads.sql"),
    },
    Migration {
        version: 17,
        name: "verify_review",
        sql: include_str!("../migrations/0017_verify_review.sql"),
    },
    Migration {
        version: 18,
        name: "provider_bindings",
        sql: include_str!("../migrations/0018_provider_bindings.sql"),
    },
    Migration {
        version: 19,
        name: "provider_runtime_sessions",
        sql: include_str!("../migrations/0019_provider_runtime_sessions.sql"),
    },
    Migration {
        version: 20,
        name: "gateway_accounting",
        sql: include_str!("../migrations/0020_gateway_accounting.sql"),
    },
    Migration {
        version: 21,
        name: "gateway_grants",
        sql: include_str!("../migrations/0021_gateway_grants.sql"),
    },
    Migration {
        version: 22,
        name: "warfare_keys",
        sql: include_str!("../migrations/0022_warfare_keys.sql"),
    },
    Migration {
        version: 23,
        name: "verified_emails",
        sql: include_str!("../migrations/0023_verified_emails.sql"),
    },
    Migration {
        version: 24,
        name: "provider_native_lifecycle",
        sql: include_str!("../migrations/0024_provider_native_lifecycle.sql"),
    },
    Migration {
        version: 25,
        name: "thread_provider_state",
        sql: include_str!("../migrations/0025_thread_provider_state.sql"),
    },
    Migration {
        version: 26,
        name: "worktree_removals",
        sql: include_str!("../migrations/0026_worktree_removals.sql"),
    },
    Migration {
        version: 27,
        name: "integrity_chain",
        sql: include_str!("../migrations/0027_integrity_chain.sql"),
    },
    Migration {
        version: 28,
        name: "placement_and_quotas",
        sql: include_str!("../migrations/0028_placement_and_quotas.sql"),
    },
    Migration {
        version: 29,
        name: "multi_instance",
        sql: include_str!("../migrations/0029_multi_instance.sql"),
    },
    Migration {
        version: 30,
        name: "durable_refs",
        sql: include_str!("../migrations/0030_durable_refs.sql"),
    },
    Migration {
        version: 31,
        name: "usage_samples",
        sql: include_str!("../migrations/0031_usage_samples.sql"),
    },
    Migration {
        version: 32,
        name: "memory_provenance",
        sql: include_str!("../migrations/0032_memory_provenance.sql"),
    },
    Migration {
        version: 33,
        name: "thread_successors",
        sql: include_str!("../migrations/0033_thread_successors.sql"),
    },
    Migration {
        version: 34,
        name: "redactable_journal",
        sql: include_str!("../migrations/0034_redactable_journal.sql"),
    },
    Migration {
        version: 35,
        name: "image_templates",
        sql: include_str!("../migrations/0035_image_templates.sql"),
    },
    Migration {
        version: 36,
        name: "redaction_rules",
        sql: include_str!("../migrations/0036_redaction_rules.sql"),
    },
    Migration {
        version: 37,
        name: "redaction_stores",
        sql: include_str!("../migrations/0037_redaction_stores.sql"),
    },
    Migration {
        version: 38,
        name: "thread_search",
        sql: include_str!("../migrations/0038_thread_search.sql"),
    },
    Migration {
        version: 39,
        name: "redaction_runs",
        sql: include_str!("../migrations/0039_redaction_runs.sql"),
    },
    Migration {
        version: 40,
        name: "machine_usage",
        sql: include_str!("../migrations/0040_machine_usage.sql"),
    },
    Migration {
        version: 41,
        name: "notes",
        sql: include_str!("../migrations/0041_notes.sql"),
    },
    Migration {
        version: 42,
        name: "loops",
        sql: include_str!("../migrations/0042_loops.sql"),
    },
    Migration {
        version: 43,
        name: "evals",
        sql: include_str!("../migrations/0043_evals.sql"),
    },
    Migration {
        version: 44,
        name: "note_proposals",
        sql: include_str!("../migrations/0044_note_proposals.sql"),
    },
    Migration {
        version: 45,
        name: "notes_eval",
        sql: include_str!("../migrations/0045_notes_eval.sql"),
    },
    Migration {
        version: 46,
        name: "skills",
        sql: include_str!("../migrations/0046_skills.sql"),
    },
    Migration {
        version: 47,
        name: "people_tasks",
        sql: include_str!("../migrations/0047_people_tasks.sql"),
    },
    Migration {
        version: 48,
        name: "approval_rules",
        sql: include_str!("../migrations/0048_approval_rules.sql"),
    },
    Migration {
        version: 49,
        name: "gateway_grant_lock",
        sql: include_str!("../migrations/0049_gateway_grant_lock.sql"),
    },
    Migration {
        version: 50,
        name: "late_model_usage",
        sql: include_str!("../migrations/0050_late_model_usage.sql"),
    },
    Migration {
        version: 51,
        name: "unprivileged_accounts",
        sql: include_str!("../migrations/0051_unprivileged_accounts.sql"),
    },
    Migration {
        version: 52,
        name: "fleet",
        sql: include_str!("../migrations/0052_fleet.sql"),
    },
    Migration {
        version: 53,
        name: "diagnostic_retention",
        sql: include_str!("../migrations/0053_diagnostic_retention.sql"),
    },
    Migration {
        version: 54,
        name: "ui_profiles",
        sql: include_str!("../migrations/0054_ui_profiles.sql"),
    },
    Migration {
        version: 55,
        name: "commerce",
        sql: include_str!("../migrations/0055_commerce.sql"),
    },
    Migration {
        version: 56,
        name: "wallet_links",
        sql: include_str!("../migrations/0056_wallet_links.sql"),
    },
    Migration {
        version: 57,
        name: "purchase_broker",
        sql: include_str!("../migrations/0057_purchase_broker.sql"),
    },
    Migration {
        version: 58,
        name: "pact_brands",
        sql: include_str!("../migrations/0058_pact_brands.sql"),
    },
    Migration {
        version: 59,
        name: "pact_device_codes",
        sql: include_str!("../migrations/0059_pact_device_codes.sql"),
    },
    Migration {
        version: 60,
        name: "heartbox",
        sql: include_str!("../migrations/0060_heartbox.sql"),
    },
    Migration {
        version: 61,
        name: "heartbox_sessions",
        sql: include_str!("../migrations/0061_heartbox_sessions.sql"),
    },
    Migration {
        version: 62,
        name: "heartbox_reviews",
        sql: include_str!("../migrations/0062_heartbox_reviews.sql"),
    },
    Migration {
        version: 63,
        name: "evaluation_funding",
        sql: include_str!("../migrations/0063_evaluation_funding.sql"),
    },
    Migration {
        version: 64,
        name: "history_search_passages",
        sql: include_str!("../migrations/0064_history_search_passages.sql"),
    },
    Migration {
        version: 65,
        name: "eval_tool_sets",
        sql: include_str!("../migrations/0065_eval_tool_sets.sql"),
    },
    Migration {
        version: 66,
        name: "upstream_sync",
        sql: include_str!("../migrations/0066_upstream_sync.sql"),
    },
    Migration {
        version: 67,
        name: "boards",
        sql: include_str!("../migrations/0067_boards.sql"),
    },
    Migration {
        version: 68,
        name: "goal_runs",
        sql: include_str!("../migrations/0068_goal_runs.sql"),
    },
    Migration {
        version: 69,
        name: "provider_session_fences",
        sql: include_str!("../migrations/0069_provider_session_fences.sql"),
    },
    Migration {
        version: 70,
        name: "subagent_spawns",
        sql: include_str!("../migrations/0070_subagent_spawns.sql"),
    },
    Migration {
        version: 71,
        name: "render_snapshots",
        sql: include_str!("../migrations/0071_render_snapshots.sql"),
    },
    Migration {
        version: 72,
        name: "task_evidence",
        sql: include_str!("../migrations/0072_task_evidence.sql"),
    },
    Migration {
        version: 73,
        name: "fleet_reviews",
        sql: include_str!("../migrations/0073_fleet_reviews.sql"),
    },
    Migration {
        version: 74,
        name: "replay_denial",
        sql: include_str!("../migrations/0074_replay_denial.sql"),
    },
    Migration {
        version: 75,
        name: "host_pool_available",
        sql: include_str!("../migrations/0075_host_pool_available.sql"),
    },
    Migration {
        version: 76,
        name: "trial_machines",
        sql: include_str!("../migrations/0076_trial_machines.sql"),
    },
    Migration {
        version: 77,
        name: "host_cpu_recent",
        sql: include_str!("../migrations/0077_host_cpu_recent.sql"),
    },
    Migration {
        version: 78,
        name: "machine_previews",
        sql: include_str!("../migrations/0078_machine_previews.sql"),
    },
    Migration {
        version: 79,
        name: "queue_uncertainty",
        sql: include_str!("../migrations/0079_queue_uncertainty.sql"),
    },
    Migration {
        version: 80,
        name: "job_reconciliations",
        sql: include_str!("../migrations/0080_job_reconciliations.sql"),
    },
    Migration {
        version: 81,
        name: "reconcile_more_jobs",
        sql: include_str!("../migrations/0081_reconcile_more_jobs.sql"),
    },
    Migration {
        version: 82,
        name: "compaction_authorizations",
        sql: include_str!("../migrations/0082_compaction_authorizations.sql"),
    },
    Migration {
        version: 83,
        name: "thread_triage",
        sql: include_str!("../migrations/0083_thread_triage.sql"),
    },
    Migration {
        version: 84,
        name: "github_issue_trigger",
        sql: include_str!("../migrations/0084_github_issue_trigger.sql"),
    },
    Migration {
        version: 85,
        name: "improvement_signals",
        sql: include_str!("../migrations/0085_improvement_signals.sql"),
    },
    Migration {
        version: 86,
        name: "app_ingest",
        sql: include_str!("../migrations/0086_app_ingest.sql"),
    },
    Migration {
        version: 89,
        name: "egress_requests",
        sql: include_str!("../migrations/0089_egress_requests.sql"),
    },
    Migration {
        version: 90,
        name: "egress_allow",
        sql: include_str!("../migrations/0090_egress_allow.sql"),
    },
    Migration {
        version: 91,
        name: "egress_retention",
        sql: include_str!("../migrations/0091_egress_retention.sql"),
    },
    Migration {
        version: 92,
        name: "github_actions",
        sql: include_str!("../migrations/0092_github_actions.sql"),
    },
    Migration {
        version: 93,
        name: "hosting_routes",
        sql: include_str!("../migrations/0093_hosting_routes.sql"),
    },
    Migration {
        version: 94,
        name: "router_workers",
        sql: include_str!("../migrations/0094_router_workers.sql"),
    },
    Migration {
        version: 97,
        name: "history_passage_linear",
        sql: include_str!("../migrations/0097_history_passage_linear.sql"),
    },
    Migration {
        version: 98,
        name: "script_snapshot_publications",
        sql: include_str!("../migrations/0098_script_snapshot_publications.sql"),
    },
    Migration {
        version: 99,
        name: "script_snapshot_references",
        sql: include_str!("../migrations/0099_script_snapshot_references.sql"),
    },
    Migration {
        version: 100,
        name: "script_snapshot_fence",
        sql: include_str!("../migrations/0100_script_snapshot_fence.sql"),
    },
    Migration {
        version: 101,
        name: "script_snapshot_deletions",
        sql: include_str!("../migrations/0101_script_snapshot_deletions.sql"),
    },
    Migration {
        version: 102,
        name: "routine_session_authority",
        sql: include_str!("../migrations/0102_routine_session_authority.sql"),
    },
];

/// The role a serving control plane can act as (`database_role` in the
/// config). The operator creates it once (`CREATE ROLE hearth_app NOLOGIN`)
/// and makes the serving login a member; every `migrate` then grants it
/// exactly what serving needs ([`apply_runtime_grants`]).
pub const RUNTIME_ROLE: &str = "hearth_app";

/// Trigger functions that refuse every change they guard. A table guarded by
/// one of them on UPDATE or DELETE gets no such right for the runtime role, so
/// even a bug or an injected statement cannot disable the trigger and rewrite
/// history: only the table owner can.
const APPEND_ONLY_FUNCTIONS: [&str; 3] = [
    "threads_append_only",
    "audit_events_append_only",
    "ssh_certificates_append_only",
];

/// Any key works; it only has to be the same for every control plane process
/// sharing a database.
const MIGRATION_LOCK: i64 = 0x6865_6172_7468;

/// Connection pool. Unix-socket and localhost connections only for now
/// (NoTls); a remote database needs TLS first.
pub fn pool(database_url: &str, max_size: usize) -> Result<Pool> {
    pool_as(database_url, max_size, None)
}

/// [`pool`] whose every connection acts as `role` from its first statement,
/// so the session holds only that role's rights (see [`RUNTIME_ROLE`]).
///
/// When traces are on ([`crate::otel::enabled`]), each query is a span under
/// the span that checked its connection out ([`crate::otel::pg`]).
pub fn pool_as(database_url: &str, max_size: usize, role: Option<&str>) -> Result<Pool> {
    let config = tokio_postgres::Config::from_str(database_url)
        .map_err(|e| Error::Invalid(format!("database_url: {e}")))?;
    let manager_config = ManagerConfig {
        recycling_method: RecyclingMethod::Fast,
    };
    let traced = crate::otel::enabled();
    let manager = if traced {
        let connect = crate::otel::pg::Connect::new(&config);
        Manager::from_connect(config, connect, manager_config)
    } else {
        Manager::from_config(config, NoTls, manager_config)
    };
    let mut builder = Pool::builder(manager).max_size(max_size);
    if traced {
        // First: they must run before any other post-create hook.
        builder = crate::otel::pg::hooks(builder);
    }
    if let Some(role) = role {
        let set_role = format!("SET ROLE {}", quote_ident(role));
        builder = builder.post_create(Hook::async_fn(move |client, _| {
            let set_role = set_role.clone();
            Box::pin(async move {
                client
                    .batch_execute(&set_role)
                    .await
                    .map_err(HookError::Backend)
            })
        }));
    }
    builder
        .build()
        .map_err(|e| Error::Internal(format!("database pool: {e}")))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What serving queries through: a pooled connection, or a transaction on
/// one. Each statement is prepared once per connection and kept (deadpool's
/// statement cache, which `RecyclingMethod::Fast` leaves in place), so a
/// query is one round trip. tokio-postgres's own methods prepare SQL passed
/// as text again on every call, a round trip of its own before the query;
/// clippy refuses them in this library (`clippy.toml`).
///
/// The migration path keeps them: its statements run around schema changes,
/// and a statement kept across one could be stale.
#[async_trait::async_trait]
pub trait GenericClient: Sync {
    /// Like `tokio_postgres::Client::execute`.
    async fn execute(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<u64, tokio_postgres::Error>;

    /// Like `tokio_postgres::Client::query`.
    async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error>;

    /// Like `tokio_postgres::Client::query_one`.
    async fn query_one(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Row, tokio_postgres::Error>;

    /// Like `tokio_postgres::Client::query_opt`.
    async fn query_opt(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Option<Row>, tokio_postgres::Error>;

    /// Like `tokio_postgres::Client::batch_execute`: the simple-query
    /// protocol, which prepares nothing.
    async fn batch_execute(&self, sql: &str) -> std::result::Result<(), tokio_postgres::Error>;
}

// Each method runs the statement it took from the cache, never the text.
#[allow(clippy::disallowed_methods)]
#[async_trait::async_trait]
impl GenericClient for ClientWrapper {
    async fn execute(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<u64, tokio_postgres::Error> {
        Client::execute(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error> {
        Client::query(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query_one(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Row, tokio_postgres::Error> {
        Client::query_one(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query_opt(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Option<Row>, tokio_postgres::Error> {
        Client::query_opt(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn batch_execute(&self, sql: &str) -> std::result::Result<(), tokio_postgres::Error> {
        Client::batch_execute(self, sql).await
    }
}

// As for a connection; the transaction shares its connection's cache.
#[allow(clippy::disallowed_methods)]
#[async_trait::async_trait]
impl<'a> GenericClient for deadpool_postgres::Transaction<'a> {
    async fn execute(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<u64, tokio_postgres::Error> {
        tokio_postgres::Transaction::execute(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error> {
        tokio_postgres::Transaction::query(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query_one(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Row, tokio_postgres::Error> {
        tokio_postgres::Transaction::query_one(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn query_opt(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Option<Row>, tokio_postgres::Error> {
        tokio_postgres::Transaction::query_opt(self, &self.prepare_cached(sql).await?, params).await
    }

    async fn batch_execute(&self, sql: &str) -> std::result::Result<(), tokio_postgres::Error> {
        tokio_postgres::Transaction::batch_execute(self, sql).await
    }
}

/// A connection checked out of the pool queries as its [`ClientWrapper`].
#[async_trait::async_trait]
impl GenericClient for deadpool_postgres::Client {
    async fn execute(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<u64, tokio_postgres::Error> {
        GenericClient::execute(&**self, sql, params).await
    }

    async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error> {
        GenericClient::query(&**self, sql, params).await
    }

    async fn query_one(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Row, tokio_postgres::Error> {
        GenericClient::query_one(&**self, sql, params).await
    }

    async fn query_opt(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> std::result::Result<Option<Row>, tokio_postgres::Error> {
        GenericClient::query_opt(&**self, sql, params).await
    }

    async fn batch_execute(&self, sql: &str) -> std::result::Result<(), tokio_postgres::Error> {
        GenericClient::batch_execute(&**self, sql).await
    }
}

/// Give [`RUNTIME_ROLE`] what serving needs, if the operator created it:
/// read and write every table, then take back UPDATE and DELETE wherever an
/// append-only trigger guards them, TRUNCATE everywhere, and any write to the
/// migration record and the audit chain head. Idempotent; runs inside every
/// `migrate`, so tables added later are covered. Returns whether the role
/// exists.
// The migration path: not cached (see [`GenericClient`]).
#[allow(clippy::disallowed_methods)]
pub async fn apply_runtime_grants(client: &impl tokio_postgres::GenericClient) -> Result<bool> {
    let exists = client
        .query_opt(
            "SELECT 1 FROM pg_roles WHERE rolname = $1",
            &[&RUNTIME_ROLE],
        )
        .await?
        .is_some();
    if !exists {
        return Ok(false);
    }
    let role = quote_ident(RUNTIME_ROLE);
    client
        .batch_execute(&format!(
            "GRANT USAGE ON SCHEMA public TO {role};
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role};
             GRANT USAGE, SELECT, UPDATE ON ALL SEQUENCES IN SCHEMA public TO {role};
             REVOKE TRUNCATE, REFERENCES, TRIGGER ON ALL TABLES IN SCHEMA public FROM {role};
             REVOKE INSERT, UPDATE, DELETE ON schema_migrations FROM {role};"
        ))
        .await?;
    let has_head: bool = client
        .query_one(
            "SELECT to_regclass('public.audit_chain_head') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_head {
        client
            .batch_execute(&format!(
                "REVOKE INSERT, UPDATE, DELETE ON audit_chain_head FROM {role}"
            ))
            .await?;
    }
    let has_history_passages: bool = client
        .query_one(
            "SELECT to_regclass('public.history_search_passages') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_history_passages {
        client
            .batch_execute(&format!(
                "REVOKE INSERT, UPDATE, DELETE ON history_search_passages FROM {role}"
            ))
            .await?;
    }
    let has_snapshot_fence: bool = client
        .query_one(
            "SELECT to_regclass('public.script_snapshot_gc_fence') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_snapshot_fence {
        client
            .batch_execute(&format!(
                "REVOKE INSERT, UPDATE, DELETE ON script_snapshot_gc_fence FROM {role}"
            ))
            .await?;
    }
    // The panel consumes receipts but has no authority to create them.
    let has_task_evidence_receipts: bool = client
        .query_one(
            "SELECT to_regclass('public.task_evidence_receipts') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_task_evidence_receipts {
        client
            .batch_execute(&format!(
                "REVOKE INSERT ON task_evidence_receipts FROM {role}"
            ))
            .await?;
    }
    // A journal payload is redacted only through redact_thread_event()
    // (migration 34), which also writes its record: the serving role may call
    // it, but not write a redaction record itself.
    let has_redaction: bool = client
        .query_one(
            "SELECT to_regclass('public.thread_event_redactions') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_redaction {
        client
            .batch_execute(&format!(
                "REVOKE INSERT ON thread_event_redactions FROM {role};
                 GRANT EXECUTE ON FUNCTION redact_thread_event(uuid, bigint, bytea, jsonb, uuid, uuid, jsonb) TO {role}"
            ))
            .await?;
    }
    // Rule sets are generated at `migrate` by the owner (migration 36,
    // redaction::rules::install), never by serving.
    let has_rules: bool = client
        .query_one(
            "SELECT to_regclass('public.redaction_rules') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_rules {
        client
            .batch_execute(&format!(
                "REVOKE INSERT ON redaction_rule_sets, redaction_rules FROM {role}"
            ))
            .await?;
    }
    // Every other store is redacted only through redact_stored() (migration
    // 37), which writes the record; the stores it covers are fixed there.
    let has_stores: bool = client
        .query_one(
            "SELECT to_regclass('public.redaction_records') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_stores {
        client
            .batch_execute(&format!(
                "REVOKE INSERT ON redaction_stores, redaction_records FROM {role};
                 GRANT EXECUTE ON FUNCTION redact_stored(text, jsonb, bytea, jsonb, uuid, uuid, jsonb) TO {role}"
            ))
            .await?;
    }
    // Gateway grants are append-only, so the serving role lacks the UPDATE
    // a row lock needs: it locks a grant only through this function
    // (migration 49), which writes nothing.
    let has_grant_lock: bool = client
        .query_one(
            "SELECT to_regprocedure('native_gateway_grant_lock(uuid, boolean)') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_grant_lock {
        client
            .batch_execute(&format!(
                "GRANT EXECUTE ON FUNCTION native_gateway_grant_lock(uuid, boolean) TO {role}"
            ))
            .await?;
    }
    // Purchase history is append-only. Acquire its row lock as the owner,
    // without granting serving permission to update the purchase itself.
    let has_purchase_lock: bool = client
        .query_one(
            "SELECT to_regprocedure('commerce_purchase_lock(uuid, uuid)') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_purchase_lock {
        client
            .batch_execute(&format!(
                "GRANT EXECUTE ON FUNCTION commerce_purchase_lock(uuid, uuid) TO {role}"
            ))
            .await?;
    }
    // The first instance records the installation's CA; none may change it.
    let has_identity: bool = client
        .query_one(
            "SELECT to_regclass('public.control_plane_identity') IS NOT NULL",
            &[],
        )
        .await?
        .get(0);
    if has_identity {
        client
            .batch_execute(&format!(
                "REVOKE UPDATE, DELETE ON control_plane_identity FROM {role}"
            ))
            .await?;
    }
    // tgtype bits: 8 = DELETE, 16 = UPDATE.
    let guarded = client
        .query(
            "SELECT c.relname::text,
                    bool_or(t.tgtype & 16 <> 0),
                    bool_or(t.tgtype & 8 <> 0)
               FROM pg_trigger t
               JOIN pg_class c ON c.oid = t.tgrelid
               JOIN pg_proc p ON p.oid = t.tgfoid
              WHERE NOT t.tgisinternal
                AND c.relnamespace = 'public'::regnamespace
                AND p.proname = ANY($1)
              GROUP BY c.relname
              ORDER BY c.relname",
            &[&APPEND_ONLY_FUNCTIONS.as_slice()],
        )
        .await?;
    for row in guarded {
        let table = quote_ident(row.get::<_, &str>(0));
        if row.get::<_, bool>(1) {
            client
                .batch_execute(&format!("REVOKE UPDATE ON {table} FROM {role}"))
                .await?;
        }
        if row.get::<_, bool>(2) {
            client
                .batch_execute(&format!("REVOKE DELETE ON {table} FROM {role}"))
                .await?;
        }
    }
    Ok(true)
}

/// Refuse to serve against a schema older (or newer) than this binary.
// Asked across another instance's `migrate`, so not cached.
#[allow(clippy::disallowed_methods)]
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

/// Apply every pending migration, then store the redaction rule set built
/// into this binary if it is not stored yet (migration 36).
pub async fn migrate(client: &mut Client) -> Result<Vec<i32>> {
    let applied = migrate_with(client, MIGRATIONS).await?;
    let rules = crate::redaction::rules::RuleSet::embedded()?;
    crate::redaction::rules::install(client, &rules).await?;
    Ok(applied)
}

/// Apply pending migrations in one transaction, under an advisory lock so two
/// processes never migrate at once. An applied migration whose text changed,
/// or a database newer than this binary, is an error: both mean the schema
/// is not what this code expects.
// The migration path: not cached (see [`GenericClient`]).
#[allow(clippy::disallowed_methods)]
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
    apply_runtime_grants(&tx).await?;
    tx.commit().await?;
    Ok(ran)
}
