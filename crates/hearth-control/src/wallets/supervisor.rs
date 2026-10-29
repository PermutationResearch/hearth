//! Owns verifier jobs across request cancellation, and joins them at server shutdown.

use std::path::PathBuf;

use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::{Error, Result};

/// Keep verifier processes bounded independently of queued requests.
const MAX_ACTIVE_VERIFIERS: usize = 32;

#[derive(Debug, Default)]
pub(super) struct Runtime {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    closed: bool,
    running: Option<Supervisor>,
}

#[derive(Debug)]
struct Supervisor {
    jobs: mpsc::Sender<Job>,
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

struct Job {
    program: PathBuf,
    args: Vec<String>,
    body: Vec<u8>,
    cancelled: oneshot::Receiver<()>,
    result: oneshot::Sender<Result<bool>>,
}

impl Runtime {
    pub(super) async fn verify(
        &self,
        program: PathBuf,
        args: Vec<String>,
        body: Vec<u8>,
    ) -> Result<bool> {
        let jobs = {
            let mut state = self.state.lock().await;
            if state.closed {
                return Err(stopped());
            }
            let supervisor = state.running.get_or_insert_with(|| {
                let (jobs, receiver) = mpsc::channel(32);
                let (stop, stopping) = watch::channel(false);
                Supervisor {
                    jobs,
                    stop,
                    join: tokio::spawn(supervise(receiver, stopping)),
                }
            });
            supervisor.jobs.clone()
        };
        // Dropping the request future drops this sender, cancelling its owned job.
        let (_cancel_on_drop, cancelled) = oneshot::channel();
        let (result, completion) = oneshot::channel();
        jobs.send(Job {
            program,
            args,
            body,
            cancelled,
            result,
        })
        .await
        .map_err(|_| stopped())?;
        completion.await.map_err(|_| stopped())?
    }

    pub(super) async fn shutdown(&self) -> Result<()> {
        // Keep concurrent shutdown callers waiting for the same drain to finish.
        let mut state = self.state.lock().await;
        state.closed = true;
        let result = if let Some(supervisor) = &mut state.running {
            let _ = supervisor.stop.send(true);
            // Keep ownership in State until the await completes, including when
            // a caller cancels shutdown and another caller resumes the drain.
            (&mut supervisor.join)
                .await
                .map_err(|_| Error::Internal("wallet verifier supervisor failed".into()))
        } else {
            Ok(())
        };
        state.running = None;
        result
    }
}

async fn supervise(mut jobs: mpsc::Receiver<Job>, mut stopping: watch::Receiver<bool>) {
    let mut active = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stopping.changed() => break,
            Some(_) = active.join_next(), if !active.is_empty() => {},
            job = jobs.recv(), if active.len() < MAX_ACTIVE_VERIFIERS => match job {
                Some(job) => {
                    let stopping = stopping.clone();
                    active.spawn(async move {
                        let result = super::proof::verify_child(
                            job.program, job.args, job.body, job.cancelled, stopping,
                        ).await;
                        let _ = job.result.send(result);
                    });
                }
                None => break,
            }
        }
    }
    jobs.close();
    while let Ok(job) = jobs.try_recv() {
        let _ = job.result.send(Err(stopped()));
    }
    while active.join_next().await.is_some() {}
}

fn stopped() -> Error {
    Error::Internal("wallet verifier is shutting down".into())
}
