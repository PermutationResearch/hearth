//! Repository registration, thread-to-repository association, and the weekly
//! improvement report (docs/plans/self-improvement.md). Registration and
//! association are team-admin actions; the report is read by any member.

use serde_json::{Value, json};
use uuid::Uuid;

use super::{Control, Target};
use crate::audit::Outcome;
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::Team;
use crate::{Error, Result};

fn scope(team: &Team) -> Target {
    Target {
        team: Some(team.id),
        ..Target::default()
    }
}

/// The four report statements, in order, keyed by name.
const REPORT_KEYS: [&str; 4] = ["baseline", "spikes", "patterns", "keep_rate"];

impl<R: HostRpc> Control<R> {
    /// Declare a repository label for the team (team admin). The key is an
    /// opaque, owner-managed identifier, never a path or credential, and it is
    /// not evidence until a published Fleet worker anchors the configured
    /// machine, path and target ref.
    pub async fn register_repo(
        &self,
        who: &Principal,
        team_slug: &str,
        repo_key: &str,
        default_ref: &str,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageImprovement, scope(&team))
            .await?;
        let key = repo_key.trim();
        let def = default_ref.trim();
        if key.is_empty() || key.chars().count() > 200 {
            return Err(Error::Invalid("repo_key has 1 to 200 characters".into()));
        }
        if def.is_empty() || def.chars().count() > 200 {
            return Err(Error::Invalid("default_ref has 1 to 200 characters".into()));
        }
        let id = Uuid::new_v4();
        let by = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people register repositories".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // The team row serializes registrations without a separate index.
        tx.query_one("SELECT id FROM teams WHERE id = $1 FOR UPDATE", &[&team.id])
            .await?;
        if tx
            .query_opt(
                "SELECT 1 FROM improvement_repositories WHERE team_id = $1 AND repo_key = $2",
                &[&team.id, &key],
            )
            .await?
            .is_some()
        {
            return Err(Error::Conflict(format!(
                "repository {key} is already registered"
            )));
        }
        tx.execute(
            "INSERT INTO improvement_repositories (id, team_id, repo_key, default_ref, created_by)
             VALUES ($1, $2, $3, $4, $5)",
            &[&id, &team.id, &key, &def, &by],
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageImprovement,
            Outcome::Ok,
            scope(&team),
            json!({"repo": id, "repo_key": key, "default_ref": def}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"id": id}))
    }

    /// Bind a published Fleet worker to the registered machine/path/ref
    /// (team admin). Ordinary threads and unverified or differently scoped
    /// runs are refused; the binding is journaled and never rewritten.
    pub async fn associate_thread_repo(
        &self,
        who: &Principal,
        team_slug: &str,
        thread: Uuid,
        repo: Uuid,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageImprovement, scope(&team))
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // The thread and the repository must both belong to this team.
        let owned = tx
            .query_opt(
                "SELECT t.machine_id FROM threads t
                  JOIN improvement_repositories r ON r.id = $2 AND r.team_id = $1
                 WHERE t.id = $3 AND t.team_id = $1",
                &[&team.id, &repo, &thread],
            )
            .await?;
        let Some(owned) = owned else {
            return Err(Error::Denied(
                "the thread and repository must belong to this team".into(),
            ));
        };
        let machine: Uuid = owned.get(0);
        self.require_on(who, Action::ViewThread, team.id, machine)
            .await?;
        crate::threads::journal::lock(&tx, thread).await?;
        // Serializes first anchoring and keeps a label from being reanchored.
        let registered = tx
            .query_one(
                "SELECT fleet_run_id, default_ref FROM improvement_repositories
                 WHERE id = $1 AND team_id = $2 FOR UPDATE",
                &[&repo, &team.id],
            )
            .await?;
        let anchor: Option<Uuid> = registered.get(0);
        let default_ref: String = registered.get(1);
        // Published Fleet evidence, not a caller-supplied path or commit,
        // binds the worker to the configured machine, path and target ref.
        let published = tx
            .query_opt(
                "SELECT p.run_id FROM improvement_fleet_publications p
                 WHERE p.worker_thread = $1 AND p.team_id = $2 AND p.target_ref = $3
                   AND ($4::uuid IS NULL OR EXISTS (
                     SELECT 1 FROM fleet_runs anchor WHERE anchor.id = $4 AND anchor.team_id = p.team_id
                       AND anchor.machine_id = p.machine_id AND anchor.repo = p.repo
                       AND anchor.target_ref = p.target_ref)) LIMIT 1",
                &[&thread, &team.id, &default_ref, &anchor],
            )
            .await?
            .ok_or_else(|| {
                Error::Denied("published Fleet evidence must bind this thread to this repository".into())
            })?;
        let run: Uuid = published.get(0);
        if anchor.is_none() {
            tx.execute(
                "UPDATE improvement_repositories SET fleet_run_id = $2 WHERE id = $1",
                &[&repo, &run],
            )
            .await?;
        }
        let updated = tx
            .execute(
                "UPDATE threads SET repo_id = $2 WHERE id = $1 AND (repo_id IS NULL OR repo_id = $2)",
                &[&thread, &repo],
            )
            .await?;
        if updated != 1 {
            return Err(Error::Conflict(
                "thread repository binding is immutable".into(),
            ));
        }
        crate::threads::journal::insert_event(
            &tx,
            thread,
            who,
            "improvement.repository_associated",
            json!({"repo_id": repo}),
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageImprovement,
            Outcome::Ok,
            scope(&team),
            json!({"thread": thread, "repo": repo}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"thread": thread, "repo": repo}))
    }

    /// The weekly improvement report for one repository (any team member).
    /// Runs the four read-only statements in a REPEATABLE READ READ ONLY
    /// snapshot over the team's own, attributed signals.
    pub async fn weekly_report(
        &self,
        who: &Principal,
        team_slug: &str,
        repo: Uuid,
        week: &str,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ViewTeam, scope(&team)).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
            &[],
        )
        .await?;
        let owned: bool = tx
            .query_opt(
                "SELECT 1 FROM improvement_repositories WHERE id = $1 AND team_id = $2",
                &[&repo, &team.id],
            )
            .await?
            .is_some();
        if !owned {
            return Err(Error::NotFound(format!(
                "repository {repo} is not this team's"
            )));
        }
        let user = who.user_id().ok_or_else(|| {
            Error::Denied("a person with machine access must request the report".into())
        })?;
        let mut out = serde_json::Map::new();
        for (key, statement) in REPORT_KEYS.iter().zip(
            crate::improvement::WEEKLY_QUERIES
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            // Serialize the rows server-side, so numeric/text/uuid columns
            // need no Rust-side per-type mapping.
            let wrapped = format!(
                "WITH improvement_signal_observations AS (
                    SELECT observation.* FROM public.improvement_signal_observations observation
                    JOIN threads source ON source.id = observation.thread_id
                    JOIN machine_grants access ON access.machine_id = source.machine_id
                     AND access.user_id = $4
                 ) SELECT coalesce(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ({statement}) t"
            );
            let value: Value = tx
                .query_one(&wrapped, &[&team.id, &repo, &week, &user])
                .await?
                .get(0);
            out.insert((*key).to_owned(), value);
        }
        tx.commit().await?;
        Ok(Value::Object(out))
    }
}
