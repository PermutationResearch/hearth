//! Finished batches become durable system inputs, claimed with the normal run
//! lease. Recovery scans also cover a crash between commit and spawning a run.
use super::*;

impl Threads {
    pub(super) async fn wake_finished_fleets(&self) -> Result<usize> {
        let candidates = self
            .inner
            .pool
            .get()
            .await?
            .query(
                "SELECT f.id,f.coordinator FROM fleet_runs f JOIN threads t ON t.id=f.coordinator
             WHERE f.state='active' AND t.state='idle' AND t.provider='builtin'
               AND EXISTS(SELECT 1 FROM fleet_items i WHERE i.run_id=f.id)
               AND NOT EXISTS(SELECT 1 FROM fleet_items i WHERE i.run_id=f.id
                              AND i.state NOT IN ('integrated','failed','uncertain','cancelled'))
             ORDER BY f.id",
                &[],
            )
            .await?;
        let mut resumed = 0;
        for candidate in candidates {
            let run: Uuid = candidate.get(0);
            let id: Uuid = candidate.get(1);
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock_ancestry(&tx, id).await?;
            // Other fleet operations hold fleet authority across remote work.
            // Never wait for that row while holding its coordinator's ancestry.
            let Some(fleet) = tx
                .query_opt(
                    "SELECT started_by,team_id,machine_id FROM fleet_runs
                 WHERE id=$1 AND state='active' FOR UPDATE SKIP LOCKED",
                    &[&run],
                )
                .await?
            else {
                continue;
            };
            let user: Uuid = fleet.get(0);
            let team: Uuid = fleet.get(1);
            let machine: Uuid = fleet.get(2);
            let Some(thread) = tx.query_opt(
                "SELECT model FROM threads t WHERE id=$1 AND state='idle' AND provider='builtin'
                 AND started_by=$2 AND team_id=$3 AND machine_id=$4
                 AND NOT requires_workspace_migration AND NOT requires_verify_review
                 AND NOT EXISTS(SELECT 1 FROM fleet_attempts WHERE worker_thread=t.id OR id=t.id)
                 AND (SELECT kind FROM thread_events WHERE thread_id=t.id
                      AND kind=ANY($5) ORDER BY seq DESC LIMIT 1)='turn.completed'",
                &[&id,&user,&team,&machine,&&TURN_ENDS[..]]).await? else {continue};
            if self.inner.models.get(&thread.get::<_, String>(0)).is_none() {
                continue;
            }
            match crate::fleet::store::authorize(&tx, user, team, machine, true).await {
                Ok(()) => {}
                Err(Error::Denied(_)) => continue,
                Err(error) => return Err(error),
            }
            let spent: bool = tx.query_one(
                "WITH RECURSIVE chain AS (
                   SELECT id,coalesce(parent_thread_id,predecessor_thread_id) AS up,token_budget,tokens_used
                   FROM threads WHERE id=$1 UNION ALL
                   SELECT t.id,coalesce(t.parent_thread_id,t.predecessor_thread_id),t.token_budget,t.tokens_used
                   FROM threads t JOIN chain c ON t.id=c.up)
                 SELECT coalesce(bool_or(token_budget IS NOT NULL AND tokens_used>=token_budget),false) FROM chain",
                &[&id]).await?.get(0);
            if spent {
                continue;
            }
            let outcomes: Value = tx.query_one(
                "SELECT jsonb_build_object('items',count(*),'integrated',count(*) FILTER(WHERE state='integrated'),
                 'failed',count(*) FILTER(WHERE state='failed'),'uncertain',count(*) FILTER(WHERE state='uncertain'),
                 'cancelled',count(*) FILTER(WHERE state='cancelled'),
                 'pending',count(*) FILTER(WHERE state NOT IN ('integrated','failed','uncertain','cancelled')))
                 FROM fleet_items WHERE run_id=$1", &[&run]).await?.get(0);
            let items = outcomes["items"].as_i64().unwrap_or(0);
            if items == 0 || outcomes["pending"] != json!(0) {
                continue;
            }
            let notified: bool = tx.query_one(
                "SELECT EXISTS(SELECT 1 FROM thread_events WHERE thread_id=$1 AND kind='fleet.ready'
                 AND payload->>'run'=$2 AND payload->'items'=$3)",
                &[&id,&run.to_string(),&json!(items)]).await?.get(0);
            if notified {
                continue;
            }
            let text = format!(
                "System fleet notification: fleet {run} has settled its {items} admitted items. \
                 Outcomes: {} integrated, {} failed, {} uncertain, {} cancelled. \
                 These item outcomes do not establish environment cleanup. Current details are available through fleet_status.",
                outcomes["integrated"],
                outcomes["failed"],
                outcomes["uncertain"],
                outcomes["cancelled"]
            );
            let owner = match self.claim(&tx, id).await {
                Ok(owner) => owner,
                Err(Error::Conflict(_)) => continue,
                Err(error) => return Err(error),
            };
            let event = insert_event(
                &tx,
                id,
                &Principal::System,
                "fleet.ready",
                json!({"run":run,"items":items,"outcomes":outcomes,"text":text}),
            )
            .await?;
            tx.commit().await?;
            drop(client);
            self.publish(id, Live::Event(event));
            self.spawn_run(id, owner).await?;
            resumed += 1;
        }
        Ok(resumed)
    }
}
