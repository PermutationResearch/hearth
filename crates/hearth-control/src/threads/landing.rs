//! Landing a subagent's worktree (docs/plans/agent-workflow.md, slice 1): a person
//! merges its branch into the branch its parent was on when the worktree was made.
//!
//! - **A person's decision.** Only the person who started the work may land it, so
//!   code the child wrote never runs under another editor's account (W-D1, W-D7).
//!   No agent has a tool for this.
//! - **A check the person confirmed.** Publication takes only a passed check, and a
//!   child has none of its own. The person supplies the command. Hearth never
//!   supplies one, because a no-op would record unchecked work as verified.
//! - **One merge path.** Fleet's `Integrator` does the work: repository config and
//!   hooks are unused, a conflict changes nothing, and a fast-forward updates the
//!   parent's checkout. It never pushes.
//! - **Uncertain stays held.** Once publication may have started, a lost reply
//!   holds both threads until observing the branch settles it. It is never replayed.

use super::*;
use crate::fleet::integration::{
    ArtifactReceipt, CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal,
    PublicationOutcome, PublicationState, Verification, VerificationOutcome,
};
use crate::fleet::worker::{ExportedBranch, export_branch_script, parse_exported_branch};
use crate::sshexec::quote;
use sha2::{Digest, Sha256};

/// One attempt per row, so the epoch never advances.
const EPOCH: i64 = 1;
const CHECK_SECS: u64 = 30 * 60;
const STEP_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CHECK_BYTES: usize = 65_536;
/// How long a try holds its threads if its control plane stops before publishing:
/// longer than the check and the steps around it.
const RESERVATION: Duration = Duration::from_secs(45 * 60);
/// A publication whose connection was lost could still be running this long.
const PUBLISH_SETTLES_AFTER: Duration = Duration::from_secs(180);

/// A worktree's row, as a landing needs it.
struct Row {
    child: Uuid,
    parent: Uuid,
    repo: String,
    path: String,
    branch: String,
    base: String,
    target_ref: String,
    started_by: Uuid,
}

/// Runs fixed scripts on the machine as the person landing.
#[derive(Clone)]
struct LandHome {
    threads: Threads,
    thread: Thread,
    who: Principal,
}

#[async_trait::async_trait]
impl IntegrationExecutor for LandHome {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        let (_tx, quiet) = watch::channel(None);
        let call = format!("land-{}", Uuid::new_v4().simple());
        let reached = self
            .threads
            .reach_as(&self.thread, &self.who, &call, &quiet)
            .await?;
        let mut session = match reached {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(Error::Host(outcome.text)),
            Reach::AccessLost(why) => return Err(Error::Denied(why)),
        };
        let ran = session
            .key
            .run(&session.target, script, None, timeout, &mut session.flag)
            .await;
        session.close().await;
        let output = ran?;
        if output.ssh_failed() || output.timed_out || output.cancelled || output.dropped != 0 {
            return Err(Error::Host(
                "the connection to the machine did not finish cleanly".into(),
            ));
        }
        Ok(CommandResult {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Candidates can be as large as the repository. The check's log and the durable
/// records stay as evidence.
fn cleanup_for(landing: Uuid, path: &str) -> Result<String> {
    let root = quote(&landing_root(path)?);
    Ok(format!(
        "rm -rf -- {root}/{landing}-stage {root}/{landing}-{EPOCH}/candidate-*\n"
    ))
}

/// Where a landing keeps its evidence: beside the worktrees, outside any checkout.
fn landing_root(path: &str) -> Result<String> {
    let parent = path
        .trim_end_matches('/')
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .filter(|parent| !parent.is_empty())
        .ok_or_else(|| Error::Invalid(format!("worktree path {path} has no parent")))?;
    Ok(format!("{parent}-landings"))
}

fn sealed_proposal(id: Uuid, base: &str, head: &str) -> Proposal {
    Proposal {
        task: None,
        attempt: id,
        epoch: EPOCH,
        base: base.into(),
        head: head.into(),
        allowed_paths: vec!["*".into()],
    }
}

impl Threads {
    /// Land worktree `id`. It returns when the landing has ended, so a caller that
    /// must not cancel it runs this in a task of its own.
    ///
    /// Landing is a decision: it merges the child's work into the parent's branch
    /// and runs `check` as this person. So it needs a browser, and a CLI token,
    /// which an agent on the person's computer can hold, cannot land
    /// (docs/decisions/decisions-need-a-browser.md).
    pub async fn land_worktree<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        id: i64,
        check: &str,
    ) -> Result<Value> {
        who.require_browser("Landing a worktree")?;
        let (machine, _, target) = control
            .machine_for(who, team, machine, Action::LandWorktree)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people land worktrees".into()))?;
        let row = self.landing_row(machine.id, id).await?;
        if row.started_by != user {
            return Err(Error::Denied(
                "only the person who started this work can land it".into(),
            ));
        }
        let identity = self.landing_identity(user).await?;
        let thread = self.thread(row.child).await?;
        let home = LandHome {
            threads: self.clone(),
            thread,
            who: who.clone(),
        };
        let integrator = Integrator::new(
            home.clone(),
            IntegrationTarget {
                repository: row.repo.clone(),
                target_ref: row.target_ref.clone(),
                artifact_root: landing_root(&row.path)?,
                author_name: identity.clone(),
                author_email: format!("{identity}@hearth.invalid"),
            },
        )?;
        // A try that may have merged settles first, and this request lands nothing new.
        if let Some(outcome) = self.settle_publishing(&integrator, &row, who).await? {
            let (settled, landed) = outcome?;
            let _ = home
                .execute(&cleanup_for(settled, &row.path)?, STEP_TIMEOUT)
                .await;
            control
                .record_ok(
                    who,
                    Action::LandWorktree,
                    target.team,
                    Some(machine.id),
                    json!({"worktree": id, "commit": landed}),
                )
                .await?;
            return Ok(json!({"state": "published", "commit": landed}));
        }
        if check.trim().is_empty() || check.len() > MAX_CHECK_BYTES {
            return Err(Error::Invalid(format!(
                "landing needs a check command of at most {MAX_CHECK_BYTES} bytes"
            )));
        }
        let landing = self.reserve_landing(id, &row, user, check).await?;
        let ran = self
            .run_landing(&integrator, &home, landing, id, &row, who, check)
            .await;
        match ran {
            Ok(Ran::Landed(commit)) => {
                let _ = home
                    .execute(&cleanup_for(landing, &row.path)?, STEP_TIMEOUT)
                    .await;
                control
                    .record_ok(
                        who,
                        Action::LandWorktree,
                        target.team,
                        Some(machine.id),
                        json!({"worktree": id, "commit": commit, "target_ref": row.target_ref}),
                    )
                    .await?;
                Ok(json!({"state": "published", "commit": commit}))
            }
            Ok(Ran::Uncertain(why)) => Err(Error::Host(why)),
            Err(error) => {
                self.refuse_reserved(landing, &error.to_string()).await?;
                let _ = home
                    .execute(&cleanup_for(landing, &row.path)?, STEP_TIMEOUT)
                    .await;
                Err(error)
            }
        }
    }

    async fn landing_row(&self, machine: Uuid, id: i64) -> Result<Row> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT w.thread_id, t.parent_thread_id, w.repo, w.path, w.branch, w.base,
                        w.target_ref, t.started_by
                   FROM machine_worktrees w JOIN threads t ON t.id = w.thread_id
                  WHERE w.id = $1 AND w.machine_id = $2 AND w.removed_at IS NULL",
                &[&id, &machine],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no worktree {id} on this machine")))?;
        let parent: Option<Uuid> = row.get(1);
        let target_ref: Option<String> = row.get(6);
        let branch: String = row.get(4);
        let (Some(parent), Some(target_ref)) = (parent, target_ref) else {
            return Err(Error::Conflict(format!(
                "{branch} has no recorded branch to land on; merge it by hand"
            )));
        };
        Ok(Row {
            child: row.get(0),
            parent,
            repo: row.get(2),
            path: row.get(3),
            branch,
            base: row.get(5),
            target_ref,
            started_by: row.get(7),
        })
    }

    async fn landing_identity(&self, user: Uuid) -> Result<String> {
        let client = self.inner.pool.get().await?;
        client
            .query_one("SELECT unix_name FROM users WHERE id = $1", &[&user])
            .await?
            .get::<_, Option<String>>(0)
            .ok_or_else(|| Error::Conflict("this account has no machine login yet".into()))
    }

    /// Hold both threads, under the lock every run start takes (`claim`).
    async fn reserve_landing(&self, id: i64, row: &Row, user: Uuid, check: &str) -> Result<Uuid> {
        let landing = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        // One order everywhere, so two landings cannot deadlock.
        let mut threads = vec![row.child, row.parent];
        threads.sort();
        for thread in &threads {
            lock(&tx, *thread).await?;
        }
        tx.execute(
            "UPDATE worktree_landings
                SET state = 'lapsed', finished_at = clock_timestamp(),
                    reason = 'its control plane stopped before publishing'
              WHERE state = 'reserved' AND reserved_until <= clock_timestamp()
                AND (child_thread = ANY($1) OR parent_thread = ANY($1))",
            &[&threads],
        )
        .await?;
        let busy: bool = tx
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM worktree_landings
                                 WHERE state IN ('reserved', 'publishing')
                                   AND (child_thread = ANY($1) OR parent_thread = ANY($1)))
                     OR EXISTS (SELECT 1 FROM worktree_removals
                                 WHERE thread_id = ANY($1) AND reserved_until > clock_timestamp())",
                &[&threads],
            )
            .await?
            .get(0);
        if busy {
            return Err(Error::Conflict(format!(
                "{} or its parent is already being landed or removed",
                row.branch
            )));
        }
        let working = tx
            .query_opt(
                "SELECT title FROM threads
                  WHERE id = ANY($1) AND state IN ('running', 'waiting_approval', 'waiting_budget')
                  LIMIT 1",
                &[&threads],
            )
            .await?;
        if let Some(working) = working {
            return Err(Error::Conflict(format!(
                "\"{}\" is still working; land {} when it stops",
                working.get::<_, String>(0),
                row.branch
            )));
        }
        let digest = format!("{:x}", Sha256::digest(check.as_bytes()));
        tx.execute(
            "INSERT INTO worktree_landings
                 (id, worktree_id, child_thread, parent_thread, person, target_ref, base,
                  check_sha256, state, reserved_until)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'reserved',
                     clock_timestamp() + make_interval(secs => $9))",
            &[
                &landing,
                &id,
                &row.child,
                &row.parent,
                &user,
                &row.target_ref,
                &row.base,
                &digest,
                &RESERVATION.as_secs_f64(),
            ],
        )
        .await?;
        tx.commit().await?;
        Ok(landing)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_landing(
        &self,
        integrator: &Integrator<LandHome>,
        home: &LandHome,
        landing: Uuid,
        worktree: i64,
        row: &Row,
        who: &Principal,
        check: &str,
    ) -> Result<Ran> {
        let root = landing_root(&row.path)?;
        let stage = format!("{root}/{landing}-stage");
        let script = export_branch_script(&row.path, &row.branch, &row.base, &stage)?;
        let exported = home.execute(&script, STEP_TIMEOUT).await?;
        let ExportedBranch {
            head,
            bundle_sha256,
        } = parse_exported_branch(&exported, &row.branch)?;
        {
            let client = self.inner.pool.get().await?;
            client
                .execute(
                    "UPDATE worktree_landings SET head = $2 WHERE id = $1",
                    &[&landing, &head],
                )
                .await?;
        }
        if integrator.contains(&head).await? {
            return Err(Error::Conflict(format!(
                "{} is already on {}",
                row.branch, row.target_ref
            )));
        }
        let proposal = sealed_proposal(landing, &row.base, &head);
        let receipt = integrator
            .receive_bundle(&proposal, &format!("{stage}/branch.bundle"), &bundle_sha256)
            .await?;
        let message = format!("Land {}", row.branch);
        let candidate = match integrator
            .prepare_with_message(&proposal, &receipt, EPOCH, &message)
            .await
        {
            Ok(candidate) => candidate,
            Err(Error::Conflict(reason)) => {
                let paths = integrator
                    .conflicting_paths(&head)
                    .await
                    .unwrap_or_default();
                if paths.is_empty() {
                    return Err(Error::Conflict(reason));
                }
                return Err(Error::Conflict(format!(
                    "{} conflicts with {} in: {}",
                    row.branch,
                    row.target_ref,
                    paths.join(", ")
                )));
            }
            Err(error) => return Err(error),
        };
        let verification = Verification {
            script: check.to_owned(),
            timeout_secs: CHECK_SECS,
        };
        let verified = match integrator.verify_outcome(candidate, &verification).await? {
            VerificationOutcome::Verified(verified) => verified,
            VerificationOutcome::Rejected(rejected) => {
                return Err(Error::Conflict(format!(
                    "the check failed, so nothing landed; its output is at {} on the machine",
                    rejected.log_path()
                )));
            }
        };
        let before = integrator.reconcile(verified.candidate()).await?;
        if before.state != PublicationState::NotPublished {
            return Err(Error::Conflict(format!(
                "{} moved during the check; land again",
                row.target_ref
            )));
        }
        let evidence = json!({
            "status": 0,
            "candidate": verified.candidate(),
            "verification_sha256": verified.verification_sha256(),
            "log_sha256": verified.log_sha256(),
            "log_path": verified.log_path(),
            "intent_path": verified.candidate().intent_path(),
        });
        self.mark_publishing(landing, &receipt, &evidence).await?;
        let sent = integrator.publish_outcome(&verified, EPOCH).await;
        // Observation decides, never the reply to the publish itself.
        let observed = match integrator.reconcile(verified.candidate()).await {
            Ok(observed) => observed,
            Err(_) => return Ok(Ran::Uncertain(uncertain(&row.branch))),
        };
        let commit = verified.candidate().commit();
        match observed.state {
            PublicationState::Published | PublicationState::AlreadyPublished
                if observed.observed_target == commit =>
            {
                if self
                    .land_published(landing, worktree, row, who, &head, commit)
                    .await
                    .is_err()
                {
                    return Ok(Ran::Uncertain(uncertain(&row.branch)));
                }
                Ok(Ran::Landed(commit.to_owned()))
            }
            PublicationState::NotPublished | PublicationState::TargetMoved
                if matches!(sent, Ok(PublicationOutcome::Refused { .. })) =>
            {
                // A fixed refusal comes before the durable intent, so nothing merged.
                let why = format!(
                    "{} moved, or its checkout has uncommitted changes; nothing landed",
                    row.target_ref
                );
                self.finish_landing(landing, "refused", &why).await?;
                Err(Error::Conflict(why))
            }
            _ => Ok(Ran::Uncertain(uncertain(&row.branch))),
        }
    }

    /// Settle a try that may have merged. `None` when there is none to settle.
    async fn settle_publishing(
        &self,
        integrator: &Integrator<LandHome>,
        row: &Row,
        who: &Principal,
    ) -> Result<Option<Result<(Uuid, String)>>> {
        let found = {
            let client = self.inner.pool.get().await?;
            client
                .query_opt(
                    "SELECT id, worktree_id, head, receipt, evidence,
                            clock_timestamp() - publishing_at > make_interval(secs => $2)
                       FROM worktree_landings
                      WHERE child_thread = $1 AND state = 'publishing'",
                    &[&row.child, &PUBLISH_SETTLES_AFTER.as_secs_f64()],
                )
                .await?
        };
        let Some(found) = found else {
            return Ok(None);
        };
        let landing: Uuid = found.get(0);
        let worktree: i64 = found.get(1);
        let head: String = found.get(2);
        let receipt: ArtifactReceipt = serde_json::from_value(found.get(3))?;
        let evidence: Value = found.get(4);
        let old_enough: bool = found.get(5);
        let proposal = sealed_proposal(landing, &row.base, &head);
        let observed = integrator
            .observe_recorded(&proposal, &receipt, &evidence)
            .await?;
        if observed.state == PublicationState::AlreadyPublished {
            self.land_published(landing, worktree, row, who, &head, &observed.candidate)
                .await?;
            return Ok(Some(Ok((landing, observed.candidate))));
        }
        if !old_enough {
            return Ok(Some(Err(Error::Conflict(format!(
                "the last try to land {} may still be running; try again in a few minutes",
                row.branch
            )))));
        }
        let why = "the last try did not merge; land again";
        self.finish_landing(landing, "refused", why).await?;
        Ok(Some(Err(Error::Conflict(why.into()))))
    }

    /// The last step that may refuse: from here a lost reply leaves it uncertain.
    async fn mark_publishing(
        &self,
        landing: Uuid,
        receipt: &ArtifactReceipt,
        evidence: &Value,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        let marked = client
            .execute(
                "UPDATE worktree_landings
                    SET state = 'publishing', publishing_at = clock_timestamp(),
                        receipt = $2, evidence = $3
                  WHERE id = $1 AND state = 'reserved' AND reserved_until > clock_timestamp()",
                &[&landing, &serde_json::to_value(receipt)?, evidence],
            )
            .await?;
        if marked != 1 {
            return Err(Error::Conflict(
                "this landing ran past its reservation; land again".into(),
            ));
        }
        Ok(())
    }

    async fn refuse_reserved(&self, landing: Uuid, reason: &str) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE worktree_landings
                    SET state = 'refused', reason = $2, finished_at = clock_timestamp()
                  WHERE id = $1 AND state = 'reserved'",
                &[&landing, &reason],
            )
            .await?;
        Ok(())
    }

    async fn finish_landing(&self, landing: Uuid, state: &str, reason: &str) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "UPDATE worktree_landings
                    SET state = $2, reason = $3, finished_at = clock_timestamp()
                  WHERE id = $1 AND state = 'publishing'",
                &[&landing, &state, &reason],
            )
            .await?;
        Ok(())
    }

    /// Record the merge in both journals, with the state, in one transaction.
    async fn land_published(
        &self,
        landing: Uuid,
        worktree: i64,
        row: &Row,
        who: &Principal,
        head: &str,
        commit: &str,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "UPDATE worktree_landings
                SET state = 'published', landed_commit = $2, finished_at = clock_timestamp()
              WHERE id = $1 AND state = 'publishing'",
            &[&landing, &commit],
        )
        .await?;
        let payload = json!({
            "worktree": worktree, "branch": row.branch, "target_ref": row.target_ref,
            "base": row.base, "head": head, "commit": commit,
        });
        let mut events = Vec::new();
        for thread in [row.child, row.parent] {
            events.push((
                thread,
                journal::insert_event(&tx, thread, who, "worktree.landed", payload.clone()).await?,
            ));
        }
        tx.commit().await?;
        for (thread, event) in events {
            self.publish(thread, Live::Event(event));
        }
        Ok(())
    }
}

/// How a landing that got past its refusals ended.
enum Ran {
    Landed(String),
    Uncertain(String),
}

fn uncertain(branch: &str) -> String {
    format!(
        "the connection dropped while landing {branch}, so it may have merged. \
         It was not retried, and its threads stay held; land again to check"
    )
}
