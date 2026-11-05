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
    /// Declare a repository label. It is not evidence until a published Fleet
    /// worker anchors the configured machine, path and target ref.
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
        // Serialize a team's registrations so the (team, repo_key) uniqueness
        // the schema comment promises is actually enforced here.
        tx.execute(
            "SELECT pg_advisory_xact_lock(hashtext($1))",
            &[&format!("repo:{}", team.id)],
        )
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

    /// Bind a published Fleet worker to the registered machine/path/ref.
    /// Ordinary threads and unverified or differently scoped runs are refused.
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
        // Serializes first anchoring and keeps a label from being reanchored.
        let registered = tx
            .query_opt(
                "SELECT fleet_run_id, default_ref FROM improvement_repositories
                 WHERE id = $1 AND team_id = $2 FOR UPDATE",
                &[&repo, &team.id],
            )
            .await?
            .ok_or_else(|| Error::Denied("repository does not belong to this team".into()))?;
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
            .ok_or_else(|| Error::Denied("published Fleet evidence must bind this thread to this repository".into()))?;
        let run: Uuid = published.get(0);
        if anchor.is_none() {
            tx.execute(
                "UPDATE improvement_repositories SET fleet_run_id = $2 WHERE id = $1",
                &[&repo, &run],
            )
            .await?;
        }
        let updated = tx.execute(
            "UPDATE threads SET repo_id = $2 WHERE id = $1 AND (repo_id IS NULL OR repo_id = $2)",
            &[&thread, &repo],
        )
        .await?;
        if updated != 1 {
            return Err(Error::Conflict(
                "thread repository binding is immutable".into(),
            ));
        }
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

    /// Start or stop the automatic seven-day keep-rate observations of one
    /// repository. Either way the caller becomes the schedule's person: the
    /// sweep observes as them, rechecking their current access each time,
    /// and pauses the schedule on a refusal.
    pub async fn set_keep_rate_schedule(
        &self,
        who: &Principal,
        team_slug: &str,
        repo: Uuid,
        enabled: bool,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageImprovement, scope(&team))
            .await?;
        let person = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people schedule observations".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.query_opt(
            "SELECT 1 FROM improvement_repositories WHERE id = $1 AND team_id = $2 FOR SHARE",
            &[&repo, &team.id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("repository {repo} is not this team's")))?;
        tx.execute(
            "INSERT INTO improvement_keep_rate_schedules (repo_id, team_id, runs_as, enabled, updated_by)
             VALUES ($1, $2, $3, $4, $3)
             ON CONFLICT (repo_id) DO UPDATE SET runs_as = EXCLUDED.runs_as,
                 enabled = EXCLUDED.enabled, paused_reason = NULL,
                 updated_by = EXCLUDED.updated_by, updated_at = clock_timestamp()",
            &[&repo, &team.id, &person, &enabled],
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::ManageImprovement,
            Outcome::Ok,
            scope(&team),
            json!({"repo": repo, "keep_rate_schedule": enabled, "runs_as": person}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"repo": repo, "enabled": enabled, "runs_as": person}))
    }

    /// A repository's keep-rate schedule and the 20 latest attempts on
    /// machines this caller may view. Being a team administrator does not
    /// grant thread access (that is per machine), so an attempt whose worker
    /// runs on a machine the caller has no viewer grant for is left out:
    /// neither its integration nor its error text is shown, only how many
    /// were left out. The schedule's own pause reason is generic for the
    /// same reason.
    pub async fn keep_rate_schedule(
        &self,
        who: &Principal,
        team_slug: &str,
        repo: Uuid,
    ) -> Result<Value> {
        let team = self.visible_team(who, team_slug).await?;
        self.require(who, Action::ManageImprovement, scope(&team))
            .await?;
        let caller = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people read keep-rate schedules".into()))?;
        let client = self.pool.get().await?;
        client
            .query_opt(
                "WITH attempts AS (
                     SELECT k.id, k.integration_id, k.runs_as, k.started_at, k.outcome,
                            k.detail, k.settled_at,
                            EXISTS (SELECT 1 FROM fleet_integrations g
                                      JOIN fleet_attempts fa ON fa.id = g.attempt_id
                                      JOIN threads w ON w.id = fa.worker_thread
                                      JOIN machine_grants mg ON mg.machine_id = w.machine_id
                                     WHERE g.id = k.integration_id AND mg.user_id = $3
                                       AND mg.role IN ('viewer', 'editor', 'owner')) AS visible
                       FROM improvement_keep_rate_attempts k WHERE k.repo_id = $1)
                 SELECT jsonb_build_object(
                     'schedule', (SELECT jsonb_build_object('enabled', s.enabled,
                                      'paused_reason', s.paused_reason, 'runs_as', s.runs_as,
                                      'updated_by', s.updated_by, 'updated_at', s.updated_at)
                                    FROM improvement_keep_rate_schedules s WHERE s.repo_id = r.id),
                     'attempts', coalesce((SELECT jsonb_agg(to_jsonb(a) - 'visible' ORDER BY a.id DESC)
                                    FROM (SELECT * FROM attempts WHERE visible
                                           ORDER BY id DESC LIMIT 20) a),
                                  '[]'::jsonb),
                     'attempts_not_shown', (SELECT count(*) FROM attempts WHERE NOT visible))
                   FROM improvement_repositories r WHERE r.id = $1 AND r.team_id = $2",
                &[&repo, &team.id, &caller],
            )
            .await?
            .map(|row| row.get(0))
            .ok_or_else(|| Error::NotFound(format!("repository {repo} is not this team's")))
    }

    /// The weekly improvement report for one repository. Runs the four
    /// read-only statements in a REPEATABLE READ READ ONLY snapshot over the
    /// team's attributed signals on the machines this caller may view (thread
    /// access is per machine), never the whole team's.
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
        // Thread access is per machine (ViewThread needs a Viewer+ grant),
        // so the report only covers the machines this caller may view.
        let caller = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people read the report".into()))?;
        let viewable: Vec<Uuid> = tx
            .query(
                "SELECT m.id FROM machines m
                  JOIN machine_grants g ON g.machine_id = m.id AND g.user_id = $2
                 WHERE m.team_id = $1 AND g.role IN ('viewer', 'editor', 'owner')",
                &[&team.id, &caller],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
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
                "SELECT coalesce(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ({statement}) t"
            );
            let value: Value = tx
                .query_one(&wrapped, &[&team.id, &repo, &week, &viewable])
                .await?
                .get(0);
            out.insert((*key).to_owned(), value);
        }
        tx.commit().await?;
        Ok(Value::Object(out))
    }
}
