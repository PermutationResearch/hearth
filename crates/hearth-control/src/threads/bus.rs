//! Stored thread events from other control-plane instances (migration 29).
//!
//! Every stored event is announced with `NOTIFY hearth_thread_events,
//! '<thread>:<seq>'` when its transaction commits, in commit order. One
//! listening connection per instance relays what is new to the viewers
//! attached here, and wakes AHP connections, which read Postgres themselves.
//! Events this instance published itself are not sent twice: each thread
//! keeps the highest sequence it delivered.
//!
//! While the listening connection is down nothing is announced. When it comes
//! back, every attached viewer is closed and reconnects from its last event id
//! (SSE `Last-Event-ID`), so nothing is lost; streamed text deltas are only
//! seen by viewers on the instance running the turn.

use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_postgres::{AsyncMessage, NoTls};
use uuid::Uuid;

use super::{Live, Threads};
use crate::{Error, Result};

pub const CHANNEL: &str = "hearth_thread_events";

/// The running relay. [`Relay::ready`] resolves once it listens;
/// [`Relay::stop`] ends it and waits.
pub struct Relay {
    task: JoinHandle<()>,
    ready: Option<oneshot::Receiver<()>>,
}

impl Relay {
    pub async fn ready(&mut self) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.await;
        }
    }

    pub async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Start relaying for `threads`, listening on its own connection to
/// `database_url` (a direct connection: LISTEN does not survive a
/// transaction-pooling proxy). Reconnects with backoff.
pub fn spawn(threads: Threads, database_url: String) -> Relay {
    let (ready_tx, ready_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut ready = Some(ready_tx);
        let mut backoff = Duration::from_millis(250);
        let mut first = true;
        loop {
            match listen(&threads, &database_url, &mut ready, first).await {
                Ok(()) => backoff = Duration::from_millis(250),
                Err(err) => eprintln!("hearth-control: thread event relay: {err}"),
            }
            first = false;
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
    Relay {
        task,
        ready: Some(ready_rx),
    }
}

async fn listen(
    threads: &Threads,
    database_url: &str,
    ready: &mut Option<oneshot::Sender<()>>,
    first: bool,
) -> Result<()> {
    let (client, mut connection) = tokio_postgres::connect(database_url, NoTls).await?;
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let mut driver = tokio::spawn(async move {
        let mut messages = futures_util::stream::poll_fn(move |cx| connection.poll_message(cx));
        while let Some(message) = messages.next().await {
            if let AsyncMessage::Notification(n) = message?
                && tx.send(n.payload().to_string()).is_err()
            {
                break;
            }
        }
        Ok::<(), tokio_postgres::Error>(())
    });
    client.batch_execute(&format!("LISTEN {CHANNEL}")).await?;
    if !first {
        // Announcements made while not listening are gone: viewers resume
        // from their own last event id instead.
        threads.close_viewers();
    }
    if let Some(ready) = ready.take() {
        let _ = ready.send(());
    }
    let mut prune = tokio::time::interval(Duration::from_secs(60));
    loop {
        tokio::select! {
            payload = rx.recv() => {
                let Some(payload) = payload else { break };
                let parsed = payload
                    .split_once(':')
                    .and_then(|(t, s)| Some((t.parse::<Uuid>().ok()?, s.parse::<i64>().ok()?)));
                if let Some((thread, seq)) = parsed {
                    threads.relay(thread, seq).await?;
                }
            }
            _ = prune.tick() => threads.prune_hub(),
            done = &mut driver => {
                return match done {
                    Ok(Ok(())) => Err(Error::Internal("the listening connection closed".into())),
                    Ok(Err(err)) => Err(err.into()),
                    Err(err) => Err(Error::Internal(format!("relay driver: {err}"))),
                };
            }
        }
    }
    driver.abort();
    Err(Error::Internal("the listening connection closed".into()))
}

impl Threads {
    /// Deliver what is new on `thread` up to `seq` to the viewers here.
    pub(crate) async fn relay(&self, thread: Uuid, seq: i64) -> Result<()> {
        // AHP connections read Postgres on their own; wake them.
        self.inner.changed.send_modify(|n| *n = n.wrapping_add(1));
        let viewers = self
            .inner
            .hub
            .lock()
            .unwrap()
            .get(&thread)
            .is_some_and(|s| s.receiver_count() > 0);
        if !viewers {
            return Ok(());
        }
        let delivered = self.inner.delivered.lock().unwrap().get(&thread).copied();
        if delivered.is_some_and(|d| d >= seq) {
            return Ok(());
        }
        // Each event is announced on its own, so with no mark yet the one
        // just announced is the first to deliver.
        let after = delivered.unwrap_or(seq - 1);
        for event in self.events(thread, after).await? {
            if event.seq > seq {
                break;
            }
            self.publish(thread, Live::Event(event));
        }
        Ok(())
    }

    /// Forget threads nobody here watches any more.
    pub(crate) fn prune_hub(&self) {
        let mut hub = self.inner.hub.lock().unwrap();
        hub.retain(|_, sender| sender.receiver_count() > 0);
        let watched: std::collections::HashSet<Uuid> = hub.keys().copied().collect();
        drop(hub);
        self.inner
            .delivered
            .lock()
            .unwrap()
            .retain(|thread, _| watched.contains(thread));
    }

    /// End every attached viewer's stream; each reconnects from its last id.
    pub(crate) fn close_viewers(&self) {
        self.inner.hub.lock().unwrap().clear();
        self.inner.delivered.lock().unwrap().clear();
        self.inner.changed.send_modify(|n| *n = n.wrapping_add(1));
    }
}
