//! Lease-fenced restart reconciliation and durable model/compaction outcomes.
use super::*;

impl Threads {
    /// Take over runs whose lease expired. Expiry fences ownership; it does
    /// not prove the original process or its upstream operation stopped. Mark the
    /// model calls they left unfinished `abandoned`, and stop uncertain model
    /// operations rather than reissuing them. Other runs resume from their
    /// journal. Called on start and then periodically. Returns how
    /// many runs were taken over or started from settled fleet batches or
    /// from waking subagents.
    pub async fn recover(&self) -> Result<usize> {
        // Background compaction holds no lease: its stopped calls are
        // settled by age, apart from turn runs.
        self.settle_background_compaction().await?;
        let candidates = self.inner.pool.get().await?.query(
            "SELECT id FROM threads WHERE state = 'running' AND lease_expires_at < clock_timestamp() ORDER BY id",
            &[],
        ).await?;
        let mut resumed = 0;
        for candidate in candidates {
            let id: Uuid = candidate.get(0);
            let owner = self.new_run_owner();
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock_ancestry(&tx, id).await?;
            let Some(row) = tx.query_opt(
                "UPDATE threads SET lease_owner = $2, lease_expires_at = clock_timestamp() + make_interval(secs => $3)
                  WHERE id = $1 AND state = 'running' AND lease_expires_at < clock_timestamp()
                  RETURNING requires_workspace_migration OR requires_verify_review",
                &[&id, &owner, &lease_interval(self.inner.lease)],
            ).await? else { continue; };
            let blocked: bool = row.get(0);
            let abandoned = tx
                .query(
                    "UPDATE model_calls SET outcome = 'abandoned', finished_at = clock_timestamp(),
                        error = 'the run lease expired while the model outcome was unknown'
                  WHERE thread_id = $1 AND outcome IS NULL AND owner <> $2
                    AND purpose <> 'gateway'
                    AND strpos(owner, $3) = 0
                  RETURNING id, purpose",
                    &[&id, &owner, &super::compaction::COMPACT_OWNER],
                )
                .await?;
            let mut published = Vec::new();
            for call in abandoned {
                let purpose: String = call.get("purpose");
                if matches!(purpose.as_str(), "turn" | "compress" | "comparison") {
                    published.push(insert_event(
                        &tx, id, &Principal::System, "model.uncertain",
                        json!({"model_call": call.get::<_, i64>("id"),
                            "reconciliation_required": true,
                            "reason": "the previous model operation was interrupted; it was not reissued"}),
                    ).await?);
                }
                if call.get::<_, String>("purpose") == "compress" {
                    published.push(insert_event(
                        &tx, id, &Principal::System, "context.compaction",
                        json!({
                            "state":"failed", "scope":"memory_part",
                            "model_call":call.get::<_, i64>("id"),
                            "reason":"control_plane_restart", "outcome":"abandoned",
                            "error":"Ownership expired during summarization; the previous model outcome is unknown."
                        }),
                    ).await?);
                }
            }
            if !blocked {
                published.push(
                    insert_event(
                        &tx,
                        id,
                        &Principal::System,
                        "turn.resumed",
                        json!({"reason":"the previous run lease expired"}),
                    )
                    .await?,
                );
            }
            tx.commit().await?;
            drop(client);
            for event in published {
                self.publish(id, Live::Event(event));
            }
            self.spawn_run(id, owner).await?;
            resumed += 1;
        }
        resumed += self.wake_finished_fleets().await?;
        resumed += self.wake_waiting_parents().await?;
        Ok(resumed)
    }
}
