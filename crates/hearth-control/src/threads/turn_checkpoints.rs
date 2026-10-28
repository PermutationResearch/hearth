//! A checkpoint at the start of every turn when the operator keeps them
//! (`[checkpoints] keep`), and retention after it
//! (docs/plans/turn-checkpoints.md). Neither ever changes how a turn ends: a
//! turn whose checkpoint fails goes on without a restore point.
use super::sessions::CheckpointFailure;
use super::*;

/// How long a turn waits for its checkpoint before going on without one.
/// A native turn's certificate keeps counting down meanwhile.
pub(super) const CHECKPOINT_BOUND: Duration = Duration::from_secs(30);
/// How long one retention pass may take.
pub(super) const PRUNE_BOUND: Duration = Duration::from_secs(60);
/// The most checkpoints an operator may keep per machine.
const MAX_CHECKPOINTS_KEPT: usize = 100;

impl Threads {
    /// Start every turn with a checkpoint of its machine's disk, and keep
    /// the newest `keep` (1..=100) of each machine.
    pub fn with_checkpoints(self, keep: usize) -> Result<Self> {
        if !(1..=MAX_CHECKPOINTS_KEPT).contains(&keep)
            || self.inner.lease < Duration::from_millis(1)
            || self.inner.lease > Duration::from_secs(300)
        {
            return Err(Error::Invalid(format!(
                "checkpoints keep 1..={MAX_CHECKPOINTS_KEPT} per machine and need a run lease of at most 300 seconds"
            )));
        }
        Ok(self.configure(|i| i.checkpoint_keep = Some(keep)))
    }

    /// Whether turns take checkpoints (`[checkpoints]` in the config).
    pub(super) fn keeps_checkpoints(&self) -> bool {
        self.inner.checkpoint_keep.is_some()
    }

    /// Publish the turn's checkpoint when the operator keeps them. A failure
    /// is journaled (`provider.checkpoint.failed`) and logged, and the turn
    /// goes on without one.
    #[tracing::instrument(name = "hearth.checkpoint.turn", skip_all)]
    pub(super) async fn checkpoint_turn(
        &self,
        turn: CheckpointTurn<'_>,
    ) -> Option<PublishedCheckpoint> {
        if !self.keeps_checkpoints() {
            return None;
        }
        let thread = turn.thread();
        let failure = match self.access() {
            Ok(access) => {
                match tokio::time::timeout(CHECKPOINT_BOUND, access.checkpoint_turn(turn)).await {
                    Ok(Ok(published)) => {
                        self.inner
                            .checkpointed
                            .lock()
                            .unwrap()
                            .insert(thread, published.machine);
                        return Some(published);
                    }
                    Ok(Err(error)) => (CheckpointFailure::of(&error), error.to_string()),
                    Err(_) => (
                        CheckpointFailure::Timeout,
                        format!("no checkpoint within {}s", CHECKPOINT_BOUND.as_secs()),
                    ),
                }
            }
            Err(error) => (CheckpointFailure::of(&error), error.to_string()),
        };
        eprintln!(
            "hearth-control: thread {thread}: the turn goes on without a checkpoint: {}",
            failure.1
        );
        let recorded = match self.provider_sessions() {
            Ok(store) => store.record_checkpoint_failure(turn, failure.0).await,
            Err(error) => Err(error),
        };
        if let Err(error) = recorded {
            eprintln!("hearth-control: thread {thread}: recording the missing checkpoint: {error}");
        }
        None
    }

    /// One bounded retention pass over `machine` once a turn that published
    /// a checkpoint has ended. Its failures are logged; the next pass tries
    /// again.
    #[tracing::instrument(name = "hearth.checkpoint.prune", skip_all)]
    pub(super) async fn prune_checkpoints_of(&self, machine: Uuid) {
        let Some(keep) = self.inner.checkpoint_keep else {
            return;
        };
        let pruned = match self.access() {
            Ok(access) => {
                tokio::time::timeout(PRUNE_BOUND, access.prune_checkpoints(machine, keep))
                    .await
                    .unwrap_or_else(|_| {
                        Err(Error::Host(format!(
                            "retention did not finish within {}s",
                            PRUNE_BOUND.as_secs()
                        )))
                    })
            }
            Err(error) => Err(error),
        };
        match pruned {
            Ok(pruned) if !pruned.failed.is_empty() => eprintln!(
                "hearth-control: machine {machine}: {} checkpoint snapshots were not released; the next pass retries",
                pruned.failed.len()
            ),
            Ok(_) => {}
            Err(error) => {
                eprintln!("hearth-control: machine {machine}: checkpoint retention: {error}")
            }
        }
    }
}
