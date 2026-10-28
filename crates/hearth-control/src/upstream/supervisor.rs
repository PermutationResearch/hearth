//! The upstream sync loop: expire stale leases, record due scheduled times,
//! then run pending syncs one at a time through each grant's home thread.
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::Upstream;
use crate::threads::{HomeIntegrationExecutor, Threads};
use crate::{Error, Result};

/// A sync's lease covers its checks plus fetching, delivery and publication.
const LEASE_MARGIN: Duration = Duration::from_secs(900);

pub struct UpstreamSupervisor {
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl UpstreamSupervisor {
    pub fn start(upstream: Arc<Upstream>, threads: Threads) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let owner = Uuid::new_v4();
        let task = tokio::spawn(async move {
            loop {
                if let Err(error) = tick(&upstream, &threads, owner, &stopped).await {
                    eprintln!("hearth-control: upstream sync: {error}");
                }
                tokio::select! {
                    _ = tokio::time::sleep(upstream.tick) => {}
                    _ = stopped.changed() => {}
                }
                if *stopped.borrow() {
                    return;
                }
            }
        });
        Self {
            stop,
            task: Some(task),
        }
    }

    /// Stop after the sync in progress (if any) settles, and join the loop.
    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.await
                .map_err(|e| Error::Internal(format!("upstream sync loop: {e}")))?;
        }
        Ok(())
    }
}

async fn tick(
    upstream: &Upstream,
    threads: &Threads,
    owner: Uuid,
    stopped: &watch::Receiver<bool>,
) -> Result<()> {
    upstream.store.expire().await?;
    upstream.store.schedule_due(jiff::Timestamp::now()).await?;
    while !*stopped.borrow() {
        // Each claim gets a lease long enough for its own grant's checks.
        let Some(claim) = upstream
            .store
            .claim(owner, LEASE_MARGIN + Duration::from_secs(3600))
            .await?
        else {
            return Ok(());
        };
        let home = HomeIntegrationExecutor::new(threads.clone(), claim.grant.thread);
        match super::driver::run(&upstream.store, &upstream.fetcher, home, &claim).await {
            Ok(state) => println!("upstream sync {}: {}", claim.sync, state.as_str()),
            Err(error) => eprintln!(
                "hearth-control: upstream sync {} stopped; its lease settles it: {error}",
                claim.sync
            ),
        }
    }
    Ok(())
}
