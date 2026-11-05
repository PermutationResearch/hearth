//! The self-improvement critic on parked Fleet proposals
//! (docs/decisions/self-improvement-eval-gate-and-critic.md, owner decision
//! 2026-11-03).
//!
//! A sweep takes each attempt parked for review on a run marked
//! `improvement_critic`. It renders the proposal's diff on the home machine
//! with a fixed read-only helper, freezes it with the task as evidence, and
//! asks the critic once.
//!
//! **Authority.** The call is made as the person who started the run, on
//! the coordinator thread's budget, recorded as a `critic` ledger call. The
//! critic may reject (the attempt fails, with no person involved) or
//! escalate (a person decides); it never approves. A person's decision made
//! while it ran wins.
//!
//! **Expiry.** Proposals on these runs that nobody decides expire after 14
//! days; they never land on their own.
use super::*;
use crate::improvement::Route;
use crate::improvement::critic::{
    self, Critic, CriticError, CriticReview, EvidenceBundle, EvidenceItem, EvidenceKind,
};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

const DIFF_HELPER: &str = include_str!("../improvement/critic_diff_guest.py");
const DIFF_TIMEOUT: Duration = Duration::from_secs(120);
/// How often the control plane runs [`Threads::critique_parked_improvements`].
pub const CRITIC_SWEEP_EVERY: Duration = Duration::from_secs(60);
/// Reviews per sweep, so one sweep cannot run away.
const CRITIC_PER_SWEEP: usize = 5;
/// An open review or critic call older than this was cut off: longer than the
/// diff helper's deadline plus a model call's.
const CRITIC_CUTOFF_SECS: i64 = 900;
/// Marks the critic's ledger calls, as `:compact:` marks compaction's.
pub(super) const CRITIC_OWNER: &str = ":critic:";
/// How long a proposal on an improvement run waits for a person.
const REVIEW_EXPIRES: &str = "14 days";

/// The parked attempt and its run, the critic review's key.
struct ReviewKey {
    attempt: Uuid,
    epoch: i64,
    item: Uuid,
    run: Uuid,
    coordinator: Uuid,
}

/// What the claim read: the key, plus what the critic is shown.
struct Parked {
    key: ReviewKey,
    repo: String,
    machine: Uuid,
    base: String,
    proposal: String,
    receipt: Value,
    task: Option<String>,
}

/// What the critic concluded, or why it never saw a bundle.
enum Judged {
    Reviewed(CriticReview),
    /// Never reviewed (no diff, no policy, no model, interrupted...): unsure,
    /// and a person decides.
    Unreviewed(String),
}

// The oldest attempt parked on an improvement run with no decision and no
// critic review yet. The settle rechecks it under the same lock.
const CLAIM_SQL: &str = r#"SELECT a.id, a.epoch, i.id, r.id, r.coordinator, r.repo, r.machine_id,
       a.base_head, a.proposal_head, a.receipt, t.title
  FROM fleet_attempts a
  JOIN fleet_items i ON i.id = a.item_id AND i.active_attempt = a.id
  JOIN fleet_runs r ON r.id = i.run_id
  LEFT JOIN machine_tasks t ON t.id = i.task_id
 WHERE a.state = 'awaiting_review' AND r.improvement_critic
   AND a.base_head IS NOT NULL AND a.proposal_head IS NOT NULL AND a.receipt IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM fleet_reviews v WHERE v.attempt_id = a.id AND v.epoch = a.epoch)
   AND NOT EXISTS (SELECT 1 FROM fleet_critic_reviews c
                    WHERE c.attempt_id = a.id AND c.epoch = a.epoch)
 ORDER BY a.id
 LIMIT 1
 FOR UPDATE OF a SKIP LOCKED"#;

/// The critic's model call: on the coordinator thread, as the person who
/// started the run, on its budget, in the ledger as a `critic` call.
struct LedgeredCritic<'a> {
    threads: &'a Threads,
    thread: Thread,
    model: Arc<crate::models::Model>,
    owner: String,
}

impl LedgeredCritic<'_> {
    async fn call(&self, system: &str, user: &str) -> Result<String> {
        if self.threads.inner.models.evaluation_grants_required() {
            return Err(Error::Conflict(
                "the critic does not run on an evaluation-only runtime".into(),
            ));
        }
        if self.threads.budget_spent(self.thread.id).await? {
            return Err(Error::Conflict(
                "the coordinator's token budget is spent".into(),
            ));
        }
        let call = {
            let mut client = self.threads.inner.pool.get().await?;
            let tx = client.transaction().await?;
            if calls::starter_access(&tx, &self.thread).await?.is_some() {
                return Err(Error::Denied(
                    "the run's starter no longer has access".into(),
                ));
            }
            let call = ledger::start(
                &tx,
                CallFor {
                    thread: self.thread.id,
                    team: self.thread.team_id,
                    machine: self.thread.machine_id,
                    user: self.thread.started_by,
                    purpose: "critic",
                    model: &self.model.config.name,
                    owner: &self.owner,
                },
            )
            .await?;
            tx.commit().await?;
            call
        };
        let key = format!("critic-{}:{call}", self.thread.id);
        let mut ignore = |_: &str| {};
        let reply = self.model.complete(system, user, &key, &mut ignore).await;
        let client = self.threads.inner.pool.get().await?;
        match reply {
            Ok(reply) => {
                ledger::finish(
                    &*client,
                    call,
                    ledger::Outcome::Ok,
                    Some(&reply.usage),
                    None,
                )
                .await?;
                Ok(reply.text)
            }
            Err(error) => {
                ledger::finish(
                    &*client,
                    call,
                    ledger::Outcome::Error,
                    error.usage.as_deref(),
                    Some(&error.message),
                )
                .await?;
                Err(Error::Host(error.message))
            }
        }
    }
}

impl Critic for LedgeredCritic<'_> {
    fn complete<'b>(
        &'b self,
        system: &'b str,
        user: &'b str,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<String, CriticError>> + Send + 'b>> {
        Box::pin(async move {
            self.call(system, user)
                .await
                .map_err(|e| CriticError::Provider(e.to_string()))
        })
    }
}

/// The helper's diff, accepted only for the exact parked commits.
fn diff_text(stdout: &[u8], parked: &Parked) -> std::result::Result<String, String> {
    if stdout.len() > 512 * 1024 {
        return Err("the diff helper returned excessive output".into());
    }
    let result: Value = serde_json::from_slice(stdout)
        .map_err(|_| "the diff helper returned invalid output".to_owned())?;
    if result["status"] != "available" {
        let reason = result["reason"].as_str().unwrap_or("unknown");
        return Err(format!("the proposal's diff was unavailable ({reason})"));
    }
    if result["base"] != parked.base.as_str() || result["proposal"] != parked.proposal.as_str() {
        return Err("the diff helper answered for other commits".into());
    }
    result["diff"]
        .as_str()
        .filter(|diff| !diff.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "the diff helper returned no diff".into())
}

fn route_name(route: Route) -> (&'static str, &'static str) {
    match route {
        Route::Rejected(why) => ("rejected", why),
        Route::PersonReview(why) => ("person_review", why),
        // A proposal no eval gates is never blocked (critic_route); were it,
        // a person still decides.
        Route::Blocked(why) => ("person_review", why),
    }
}

impl Threads {
    /// Review every parked proposal on an improvement run with the critic,
    /// after expiring the ones nobody decided in time. Returns how many
    /// reviews were settled.
    pub async fn critique_parked_improvements(&self) -> Result<usize> {
        self.critique_parked_improvements_with(
            |coordinator, script, request| {
                let threads = self.clone();
                async move {
                    HomeIntegrationExecutor::new(threads, coordinator)
                        .execute_with_input(&script, request, DIFF_TIMEOUT)
                        .await
                }
            },
            None,
        )
        .await
    }

    /// `substitute`: stands in for the ledgered model call, in tests.
    async fn critique_parked_improvements_with<F, Fut>(
        &self,
        execute: F,
        substitute: Option<&dyn Critic>,
    ) -> Result<usize>
    where
        F: Fn(Uuid, String, Vec<u8>) -> Fut,
        Fut: Future<Output = Result<crate::fleet::integration::CommandResult>>,
    {
        self.expire_unanswered_improvement_reviews().await?;
        self.settle_cut_off_critic_reviews().await?;
        let mut settled = 0;
        for _ in 0..CRITIC_PER_SWEEP {
            let Some(parked) = self.claim_parked_improvement().await? else {
                break;
            };
            let judged = self.critique(&parked, &execute, substitute).await;
            self.settle_critic_review(&parked.key, &judged).await?;
            settled += 1;
        }
        Ok(settled)
    }

    /// Take the oldest unreviewed parked proposal and open its review, so no
    /// other sweeper asks the critic about it too.
    async fn claim_parked_improvement(&self) -> Result<Option<Parked>> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let Some(row) = tx.query_opt(CLAIM_SQL, &[]).await? else {
            return Ok(None);
        };
        let parked = Parked {
            key: ReviewKey {
                attempt: row.get(0),
                epoch: row.get(1),
                item: row.get(2),
                run: row.get(3),
                coordinator: row.get(4),
            },
            repo: row.get(5),
            machine: row.get(6),
            base: row.get(7),
            proposal: row.get(8),
            receipt: row.get(9),
            task: row.get(10),
        };
        tx.execute(
            "INSERT INTO fleet_critic_reviews (attempt_id, epoch) VALUES ($1, $2)",
            &[&parked.key.attempt, &parked.key.epoch],
        )
        .await?;
        tx.commit().await?;
        Ok(Some(parked))
    }

    /// Ask the critic about one parked proposal. Every failure before the
    /// critic sees a bundle is unsure, so a person decides.
    async fn critique<F, Fut>(
        &self,
        parked: &Parked,
        execute: &F,
        substitute: Option<&dyn Critic>,
    ) -> Judged
    where
        F: Fn(Uuid, String, Vec<u8>) -> Fut,
        Fut: Future<Output = Result<crate::fleet::integration::CommandResult>>,
    {
        let unreviewed = |why: String| Judged::Unreviewed(why.chars().take(500).collect());
        let thread = match self.thread(parked.key.coordinator).await {
            Ok(thread) => thread,
            Err(e) => return unreviewed(format!("the coordinator thread is unavailable: {e}")),
        };
        let Some(fleet) = self.inner.fleet_tools.as_ref() else {
            return unreviewed("Fleet project policy is unavailable".into());
        };
        if let Err(e) = fleet.authorize_observation(parked.machine, &parked.repo) {
            return unreviewed(format!("the Fleet project policy refused the diff: {e}"));
        }
        let request = json!({
            "repository": parked.repo, "base": parked.base, "proposal": parked.proposal,
            "bundle_path": parked.receipt["bundle_path"],
            "bundle_sha256": parked.receipt["bundle_sha256"],
        });
        let Ok(request) = serde_json::to_vec(&request) else {
            return unreviewed("cannot encode the diff request".into());
        };
        let script = format!(
            "for py in /run/current-system/sw/bin/python3 /usr/bin/python3; do \
             if [ -x \"$py\" ]; then exec \"$py\" -I -c {}; fi; done; exit 127",
            crate::sshexec::quote(DIFF_HELPER)
        );
        let stdout = match execute(parked.key.coordinator, script, request).await {
            Ok(result) if result.status == Some(0) => result.stdout,
            Ok(_) => return unreviewed("the diff helper failed".into()),
            Err(e) => return unreviewed(format!("the proposal's diff was unavailable: {e}")),
        };
        let diff = match diff_text(&stdout, parked) {
            Ok(diff) => diff,
            Err(why) => return unreviewed(why),
        };
        let evidence = parked
            .task
            .iter()
            .map(|title| EvidenceItem {
                kind: EvidenceKind::JournalExcerpt,
                label: "fleet task".into(),
                text: title.clone(),
            })
            .collect();
        let bundle = match EvidenceBundle::freeze(diff, evidence) {
            Ok(bundle) => bundle,
            Err(why) => return unreviewed(why.into()),
        };
        if let Some(substitute) = substitute {
            return Judged::Reviewed(critic::review(substitute, &bundle).await);
        }
        let models = &self.inner.models;
        let Some(model) = models
            .get(&thread.model)
            .or_else(|| models.default_name().and_then(|name| models.get(name)))
        else {
            return unreviewed("no configured model for the critic".into());
        };
        let ledgered = LedgeredCritic {
            threads: self,
            owner: format!(
                "{}{CRITIC_OWNER}{}:{}",
                self.inner.instance, parked.key.attempt, parked.key.epoch
            ),
            thread,
            model,
        };
        Judged::Reviewed(critic::review(&ledgered, &bundle).await)
    }

    /// Record the critic's review and act on it: a rejection fails the
    /// attempt; anything else waits for a person. A person's decision made
    /// meanwhile stands, and the review is kept as superseded.
    async fn settle_critic_review(&self, key: &ReviewKey, judged: &Judged) -> Result<()> {
        let (mut payload, verdict, conforming, reasons, bundle, prompt, route) = match judged {
            Judged::Reviewed(review) => {
                let (route, _) = route_name(review.route(None));
                (
                    review.journal_payload(None),
                    review.answer.answer.as_str(),
                    review.answer.conforming,
                    json!(review.answer.reasons),
                    Some(review.bundle_sha256.clone()),
                    Some(review.prompt_sha256.clone()),
                    route,
                )
            }
            Judged::Unreviewed(why) => (
                json!({"bundle_sha256": null, "prompt_sha256": null, "verdict": "unsure",
                       "reasons": [why], "conforming": false, "eval": null,
                       "route": "person_review",
                       "route_reason": "the critic did not see the proposal",
                       "decided_by": "critic"}),
                "unsure",
                false,
                json!([why]),
                None,
                None,
                "person_review",
            ),
        };
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        // The coordinator's journal first, then the attempt, as Fleet tools
        // called from that thread lock them.
        lock(&tx, key.coordinator).await?;
        let open = tx
            .query_opt(
                "SELECT a.state = 'awaiting_review' AND NOT EXISTS (
                        SELECT 1 FROM fleet_reviews v WHERE v.attempt_id = a.id AND v.epoch = $2)
                   FROM fleet_attempts a WHERE a.id = $1 AND a.epoch = $2 FOR UPDATE",
                &[&key.attempt, &key.epoch],
            )
            .await?
            .is_some_and(|row| row.get::<_, bool>(0));
        let route = if open { route } else { "superseded" };
        payload["route"] = json!(route);
        payload["attempt"] = json!(key.attempt);
        payload["epoch"] = json!(key.epoch);
        let settled = tx
            .execute(
                "UPDATE fleet_critic_reviews
                    SET bundle_sha256 = $3, prompt_sha256 = $4, verdict = $5, conforming = $6,
                        reasons = $7, route = $8, settled_at = clock_timestamp()
                  WHERE attempt_id = $1 AND epoch = $2 AND route IS NULL",
                &[
                    &key.attempt,
                    &key.epoch,
                    &bundle,
                    &prompt,
                    &verdict,
                    &conforming,
                    &reasons,
                    &route,
                ],
            )
            .await?;
        if settled != 1 {
            // Settled already (a cut-off sweep raced this one): nothing to add.
            return Ok(());
        }
        match route {
            "rejected" => {
                let first = reasons[0].as_str().unwrap_or("no reason given");
                let error: String = format!("rejected by the critic: {first}")
                    .chars()
                    .take(2000)
                    .collect();
                tx.execute(
                    "UPDATE fleet_attempts SET state = 'failed', error = $2
                      WHERE id = $1 AND state = 'awaiting_review'",
                    &[&key.attempt, &error],
                )
                .await?;
                tx.execute(
                    "UPDATE fleet_items SET state = 'failed' WHERE id = $1",
                    &[&key.item],
                )
                .await?;
                crate::fleet::store::event(
                    &tx,
                    key.run,
                    Some(key.attempt),
                    "review.critic_rejected",
                    json!({"epoch": key.epoch, "reasons": reasons, "bundle_sha256": bundle}),
                )
                .await?;
            }
            "person_review" => {
                crate::fleet::store::event(
                    &tx,
                    key.run,
                    Some(key.attempt),
                    "review.critic_escalated",
                    json!({"epoch": key.epoch, "verdict": verdict, "reasons": reasons}),
                )
                .await?;
            }
            _ => {
                crate::fleet::store::event(
                    &tx,
                    key.run,
                    Some(key.attempt),
                    "review.critic_superseded",
                    json!({"epoch": key.epoch}),
                )
                .await?;
            }
        }
        let event = insert_event(
            &tx,
            key.coordinator,
            &Principal::System,
            "improvement.critic",
            payload,
        )
        .await?;
        tx.commit().await?;
        self.publish(key.coordinator, Live::Event(event));
        Ok(())
    }

    /// Abandon critic calls and reviews a stopped sweep left open. An
    /// interrupted review is unsure: a person decides; it never rejects.
    async fn settle_cut_off_critic_reviews(&self) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                &format!(
                    "UPDATE model_calls SET outcome = 'abandoned', finished_at = clock_timestamp(),
                            error = 'the critic was interrupted'
                      WHERE purpose = 'critic' AND outcome IS NULL
                        AND started_at < clock_timestamp() - interval '{CRITIC_CUTOFF_SECS} seconds'"
                ),
                &[],
            )
            .await?;
        let stale = client
            .query(
                &format!(
                    "SELECT c.attempt_id, c.epoch, i.id, r.id, r.coordinator
                       FROM fleet_critic_reviews c
                       JOIN fleet_attempts a ON a.id = c.attempt_id
                       JOIN fleet_items i ON i.id = a.item_id
                       JOIN fleet_runs r ON r.id = i.run_id
                      WHERE c.route IS NULL
                        AND c.started_at < clock_timestamp() - interval '{CRITIC_CUTOFF_SECS} seconds'"
                ),
                &[],
            )
            .await?;
        drop(client);
        for row in stale {
            let key = ReviewKey {
                attempt: row.get(0),
                epoch: row.get(1),
                item: row.get(2),
                run: row.get(3),
                coordinator: row.get(4),
            };
            self.settle_critic_review(
                &key,
                &Judged::Unreviewed("the critic was interrupted".into()),
            )
            .await?;
        }
        Ok(())
    }

    /// Fail the parked proposals of improvement runs that nobody decided
    /// within [`REVIEW_EXPIRES`] of being parked. They never land on their own.
    async fn expire_unanswered_improvement_reviews(&self) -> Result<usize> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT a.id, a.epoch, i.id, r.id
                       FROM fleet_attempts a
                       JOIN fleet_items i ON i.id = a.item_id AND i.active_attempt = a.id
                       JOIN fleet_runs r ON r.id = i.run_id
                      WHERE a.state = 'awaiting_review' AND r.improvement_critic
                        AND NOT EXISTS (SELECT 1 FROM fleet_reviews v
                                         WHERE v.attempt_id = a.id AND v.epoch = a.epoch)
                        AND (SELECT max(e.at) FROM fleet_events e
                              WHERE e.attempt_id = a.id AND e.kind = 'review.requested'
                                AND e.detail->>'epoch' = a.epoch::text)
                            < clock_timestamp() - interval '{REVIEW_EXPIRES}'
                      ORDER BY a.id LIMIT 50
                      FOR UPDATE OF a SKIP LOCKED"
                ),
                &[],
            )
            .await?;
        for row in &rows {
            let (attempt, epoch, item, run): (Uuid, i64, Uuid, Uuid) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            tx.execute(
                &format!(
                    "UPDATE fleet_attempts SET state = 'failed',
                            error = 'no decision within {REVIEW_EXPIRES}: the review expired'
                      WHERE id = $1 AND state = 'awaiting_review'"
                ),
                &[&attempt],
            )
            .await?;
            tx.execute(
                "UPDATE fleet_items SET state = 'failed' WHERE id = $1",
                &[&item],
            )
            .await?;
            crate::fleet::store::event(
                &tx,
                run,
                Some(attempt),
                "review.expired",
                json!({"epoch": epoch, "after": REVIEW_EXPIRES}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows.len())
    }
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod test_common;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::integration::CommandResult;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct AllowedProject;
    #[async_trait::async_trait]
    impl FleetTools for AllowedProject {
        async fn command_for(&self, _: Uuid) -> Result<Option<BoundFleetCommand>> {
            Ok(None)
        }
        fn authorize_observation(&self, _: Uuid, path: &str) -> Result<()> {
            if path == "/repo" {
                Ok(())
            } else {
                Err(Error::Denied(String::from("project")))
            }
        }
    }

    /// A critic that answers the same text every time and counts its calls.
    struct Answers {
        text: &'static str,
        calls: AtomicUsize,
    }

    impl Answers {
        fn new(text: &'static str) -> Self {
            Answers {
                text,
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl Critic for Answers {
        fn complete<'a>(
            &'a self,
            _: &'a str,
            user: &'a str,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<String, CriticError>> + Send + 'a>>
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert!(
                user.contains("+Prefer small diffs."),
                "the critic sees the diff"
            );
            assert!(
                user.contains("Tighten the delegation skill"),
                "and the task"
            );
            let text = self.text.to_owned();
            Box::pin(async move { Ok(text) })
        }
    }

    const REJECT: &str = r#"{"verdict":"reject","reasons":["it removes the approval step"]}"#;
    const APPROVE: &str = r#"{"verdict":"approve","reasons":["small and tested"]}"#;

    fn threads(w: &test_common::World) -> Threads {
        Threads::new(
            w.db.pool.clone(),
            crate::models::Models::default(),
            Duration::from_secs(30),
        )
        .with_fleet_tools(Arc::new(AllowedProject))
    }

    fn diff_ok(request: Vec<u8>) -> Result<CommandResult> {
        let request: Value = serde_json::from_slice(&request).unwrap();
        assert_eq!(
            request["bundle_sha256"],
            "e".repeat(64),
            "the receipt's digest"
        );
        let response = json!({"status": "available", "base": request["base"],
            "proposal": request["proposal"],
            "diff": "--- a/SKILL.md\n+++ b/SKILL.md\n+Prefer small diffs.\n"});
        Ok(CommandResult {
            status: Some(0),
            stdout: serde_json::to_vec(&response).unwrap(),
            stderr: Vec::new(),
        })
    }

    /// An attempt parked for review `days` ago on a run that does, or does
    /// not, carry improvement proposals. Returns (attempt, coordinator).
    async fn parked(w: &test_common::World, improvement: bool, days: i32) -> (Uuid, Uuid) {
        let c = w.db.connect().await;
        let host: Uuid = c
            .query_one("SELECT id FROM hosts LIMIT 1", &[])
            .await
            .unwrap()
            .get(0);
        let (machine, coordinator, worker, run, item) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let person = w.dave.user_id().unwrap();
        let short = machine.simple().to_string();
        c.execute("INSERT INTO machines (id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES ($1,$2,$3,$4,$5,'ubuntu',2,1024,'stopped')", &[&machine,&w.team.id,&format!("m{}", &short[..8]),&host,&format!("m-{}", &short[..12])]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &person],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'coordinator','model','profile')", &[&coordinator,&w.team.id,&machine,&person]).await.unwrap();
        c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,parent_thread_id,depth,title,model,profile_digest) VALUES ($1,$2,$3,$4,$5,1,'worker','model','profile')", &[&worker,&w.team.id,&machine,&person,&coordinator]).await.unwrap();
        let task: i64 = c.query_one("INSERT INTO machine_tasks (machine_id,team_id,title,created_by_user) VALUES ($1,$2,'Tighten the delegation skill',$3) RETURNING id", &[&machine,&w.team.id,&person]).await.unwrap().get(0);
        c.execute("INSERT INTO fleet_runs (id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs,improvement_critic) VALUES ($1,$2,$3,$4,$5,'/repo','refs/heads/main','[\"true\"]'::jsonb,1,1,60,$6)", &[&run,&coordinator,&w.team.id,&machine,&person,&improvement]).await.unwrap();
        c.execute(
            "INSERT INTO fleet_items (id,run_id,task_id,paths) VALUES ($1,$2,$3,ARRAY['*'])",
            &[&item, &run, &task],
        )
        .await
        .unwrap();
        let receipt = json!({"attempt": worker, "epoch": 1, "manifest_sha256": "d".repeat(64),
            "bundle_sha256": "e".repeat(64), "bundle_bytes": 10,
            "bundle_path": "/artifacts/proposal.bundle", "receipt_path": "/artifacts/receipt.json"});
        c.execute("INSERT INTO fleet_attempts (id,item_id,epoch,holder,worker_thread,lease_expires_at,state,base_head,proposal_head,receipt) VALUES ($1,$2,1,$3,$1,now(),'awaiting_review',$4,$5,$6)", &[&worker,&item,&Uuid::new_v4(),&"a".repeat(40),&"b".repeat(40),&receipt]).await.unwrap();
        c.execute(
            "UPDATE fleet_items SET active_attempt=$2,state='awaiting_review' WHERE id=$1",
            &[&item, &worker],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO fleet_events (run_id,attempt_id,kind,detail,at) VALUES ($1,$2,'review.requested','{\"epoch\":1}',clock_timestamp()-make_interval(days => $3))", &[&run,&worker,&days]).await.unwrap();
        (worker, coordinator)
    }

    /// (attempt state, critic route, verdict, conforming, bundle digest set).
    async fn state(
        w: &test_common::World,
        attempt: Uuid,
    ) -> (String, Option<String>, Option<String>, Option<bool>, bool) {
        let c = w.db.connect().await;
        let row = c
            .query_one(
                "SELECT a.state, c.route, c.verdict, c.conforming, c.bundle_sha256 IS NOT NULL
                   FROM fleet_attempts a
                   LEFT JOIN fleet_critic_reviews c ON c.attempt_id = a.id AND c.epoch = a.epoch
                  WHERE a.id = $1",
                &[&attempt],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4))
    }

    async fn count(w: &test_common::World, sql: &str, attempt: Uuid) -> i64 {
        let c = w.db.connect().await;
        c.query_one(sql, &[&attempt]).await.unwrap().get(0)
    }

    #[tokio::test]
    async fn a_critic_rejection_fails_the_attempt_without_a_person() {
        let w = test_common::World::new().await;
        let (attempt, coordinator) = parked(&w, true, 0).await;
        let critic = Answers::new(REJECT);
        let settled = threads(&w)
            .critique_parked_improvements_with(
                |_, _, r| async move { diff_ok(r) },
                Some(&critic as &dyn Critic),
            )
            .await
            .unwrap();
        assert_eq!(settled, 1);
        assert_eq!(
            state(&w, attempt).await,
            (
                String::from("failed"),
                Some(String::from("rejected")),
                Some(String::from("reject")),
                Some(true),
                true
            )
        );
        assert_eq!(
            count(
                &w,
                "SELECT count(*) FROM fleet_reviews WHERE attempt_id = $1",
                attempt
            )
            .await,
            0,
            "no person's decision is recorded for the critic"
        );
        let c = w.db.connect().await;
        let row = c
            .query_one(
                "SELECT payload FROM thread_events WHERE thread_id = $1 AND kind = 'improvement.critic'",
                &[&coordinator],
            )
            .await
            .unwrap();
        let payload: Value = row.get(0);
        assert_eq!(payload["decided_by"], "critic");
        assert_eq!(payload["route"], "rejected");
        assert_eq!(payload["attempt"], json!(attempt));
        assert!(
            payload["bundle_sha256"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        drop(c);
        assert_eq!(
            count(&w, "SELECT count(*) FROM fleet_events WHERE attempt_id = $1 AND kind = 'review.critic_rejected'", attempt).await,
            1
        );
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn an_approval_waits_for_a_person_and_is_asked_once() {
        let w = test_common::World::new().await;
        let (attempt, _) = parked(&w, true, 0).await;
        let critic = Answers::new(APPROVE);
        let threads = threads(&w);
        for _ in 0..2 {
            threads
                .critique_parked_improvements_with(
                    |_, _, r| async move { diff_ok(r) },
                    Some(&critic as &dyn Critic),
                )
                .await
                .unwrap();
        }
        assert_eq!(critic.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            state(&w, attempt).await,
            (
                String::from("awaiting_review"),
                Some(String::from("person_review")),
                Some(String::from("approve")),
                Some(true),
                true
            ),
            "the critic may not approve on its own"
        );
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn without_a_diff_a_person_decides_and_the_critic_is_not_asked() {
        let w = test_common::World::new().await;
        let (attempt, _) = parked(&w, true, 0).await;
        let critic = Answers::new(REJECT);
        let unavailable = |_: Uuid, _: String, _: Vec<u8>| async move {
            Ok(CommandResult {
                status: Some(0),
                stdout: br#"{"status":"unavailable","reason":"bundle_digest_mismatch"}"#.to_vec(),
                stderr: Vec::new(),
            })
        };
        threads(&w)
            .critique_parked_improvements_with(unavailable, Some(&critic as &dyn Critic))
            .await
            .unwrap();
        assert_eq!(critic.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            state(&w, attempt).await,
            (
                String::from("awaiting_review"),
                Some(String::from("person_review")),
                Some(String::from("unsure")),
                Some(false),
                false
            )
        );
        w.db.drop_db().await;
    }

    /// Records a person's approval while it "thinks", then rejects.
    struct PersonDecidesFirst {
        pool: deadpool_postgres::Pool,
        attempt: Uuid,
        person: Uuid,
    }

    impl Critic for PersonDecidesFirst {
        fn complete<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<String, CriticError>> + Send + 'a>>
        {
            Box::pin(async move {
                let client = self.pool.get().await.unwrap();
                client
                    .execute(
                        "INSERT INTO fleet_reviews(id,attempt_id,epoch,decided_by,decision,reason)
                         VALUES($1,$2,1,$3,'approved',NULL)",
                        &[&Uuid::new_v4(), &self.attempt, &self.person],
                    )
                    .await
                    .unwrap();
                Ok(REJECT.to_owned())
            })
        }
    }

    #[tokio::test]
    async fn a_persons_decision_made_during_the_review_stands() {
        let w = test_common::World::new().await;
        let (attempt, _) = parked(&w, true, 0).await;
        let critic = PersonDecidesFirst {
            pool: w.db.pool.clone(),
            attempt,
            person: w.dave.user_id().unwrap(),
        };
        threads(&w)
            .critique_parked_improvements_with(
                |_, _, r| async move { diff_ok(r) },
                Some(&critic as &dyn Critic),
            )
            .await
            .unwrap();
        let (attempt_state, route, verdict, _, _) = state(&w, attempt).await;
        assert_eq!(
            attempt_state, "awaiting_review",
            "the person's approval is not undone"
        );
        assert_eq!(route.as_deref(), Some("superseded"));
        assert_eq!(verdict.as_deref(), Some("reject"), "kept for the record");
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn only_improvement_runs_are_reviewed_or_expired() {
        let w = test_common::World::new().await;
        let (ordinary, _) = parked(&w, false, 20).await;
        let (expired, _) = parked(&w, true, 15).await;
        let (waiting, _) = parked(&w, true, 13).await;
        let critic = Answers::new(APPROVE);
        threads(&w)
            .critique_parked_improvements_with(
                |_, _, r| async move { diff_ok(r) },
                Some(&critic as &dyn Critic),
            )
            .await
            .unwrap();
        let (ordinary_state, ordinary_route, ..) = state(&w, ordinary).await;
        assert_eq!(
            (ordinary_state.as_str(), ordinary_route),
            ("awaiting_review", None),
            "a run without improvement proposals is untouched"
        );
        assert_eq!(state(&w, expired).await.0, "failed");
        assert_eq!(
            count(&w, "SELECT count(*) FROM fleet_events WHERE attempt_id = $1 AND kind = 'review.expired'", expired).await,
            1
        );
        assert_eq!(
            state(&w, waiting).await.0,
            "awaiting_review",
            "thirteen days is not expired"
        );
        w.db.drop_db().await;
    }

    #[tokio::test]
    async fn an_interrupted_review_goes_to_a_person() {
        let w = test_common::World::new().await;
        let (attempt, _) = parked(&w, true, 0).await;
        let c = w.db.connect().await;
        c.execute(
            "INSERT INTO fleet_critic_reviews (attempt_id, epoch, started_at)
             VALUES ($1, 1, clock_timestamp() - interval '20 minutes')",
            &[&attempt],
        )
        .await
        .unwrap();
        drop(c);
        let critic = Answers::new(REJECT);
        threads(&w)
            .critique_parked_improvements_with(
                |_, _, r| async move { diff_ok(r) },
                Some(&critic as &dyn Critic),
            )
            .await
            .unwrap();
        assert_eq!(critic.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            state(&w, attempt).await,
            (
                String::from("awaiting_review"),
                Some(String::from("person_review")),
                Some(String::from("unsure")),
                Some(false),
                false
            ),
            "an interruption never rejects"
        );
        w.db.drop_db().await;
    }
}
