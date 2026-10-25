//! Owns fixed protocol-helper children across requester cancellation and shutdown.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use super::PaymentsConfig;
use crate::{Error, Result};

#[derive(Debug, Default)]
pub(crate) struct Runtime {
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
    result: oneshot::Sender<Result<Value>>,
}

impl PaymentsConfig {
    pub(crate) async fn call(&self, body: Value) -> Result<Value> {
        self.validate()?;
        let body = serde_json::to_vec(&body)?;
        if body.len() > 1_048_576 {
            return Err(Error::Invalid(
                "payment helper input exceeds its limit".into(),
            ));
        }
        self.runtime
            .run(self.program.clone(), self.args.clone(), body)
            .await
    }
}

impl Runtime {
    async fn run(&self, program: PathBuf, args: Vec<String>, body: Vec<u8>) -> Result<Value> {
        let jobs = {
            let mut state = self.state.lock().await;
            if state.closed {
                return Err(stopped());
            }
            state
                .running
                .get_or_insert_with(|| {
                    let (jobs, receiver) = mpsc::channel(32);
                    let (stop, stopping) = watch::channel(false);
                    Supervisor {
                        jobs,
                        stop,
                        join: tokio::spawn(supervise(receiver, stopping)),
                    }
                })
                .jobs
                .clone()
        };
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

    pub(crate) async fn shutdown(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        state.closed = true;
        let result = if let Some(supervisor) = &mut state.running {
            let _ = supervisor.stop.send(true);
            // Keep the handle owned if this shutdown waiter itself is cancelled.
            (&mut supervisor.join)
                .await
                .map_err(|_| Error::Internal("payment helper supervisor failed".into()))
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
            job = jobs.recv(), if active.len() < 32 => match job {
                Some(job) => {
                    let stopping = stopping.clone();
                    active.spawn(async move {
                        let result = child(job.program, job.args, job.body, job.cancelled, stopping).await;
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

async fn child(
    program: PathBuf,
    args: Vec<String>,
    body: Vec<u8>,
    mut cancelled: oneshot::Receiver<()>,
    mut stopping: watch::Receiver<bool>,
) -> Result<Value> {
    if *stopping.borrow()
        || matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        )
    {
        return Err(stopped());
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| Error::Internal(format!("payment helper launch: {error}")))?;
    let operation = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Internal("payment helper stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Internal("payment helper stdout unavailable".into()))?;
        stdin
            .write_all(&body)
            .await
            .map_err(|_| Error::Internal("payment helper input failed".into()))?;
        drop(stdin);
        let mut output = Vec::new();
        stdout
            .take(2_097_153)
            .read_to_end(&mut output)
            .await
            .map_err(|_| Error::Internal("payment helper output failed".into()))?;
        if output.len() > 2_097_152 {
            return Err(Error::Internal(
                "payment helper output exceeded its limit".into(),
            ));
        }
        if !child
            .wait()
            .await
            .map_err(|_| Error::Internal("payment helper wait failed".into()))?
            .success()
        {
            return Err(Error::Host("payment protocol helper failed".into()));
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Reply {
            Success { ok: bool, value: Value },
            Failure { ok: bool, error: String },
        }
        match serde_json::from_slice::<Reply>(&output)
            .map_err(|_| Error::Internal("payment helper returned an invalid response".into()))?
        {
            Reply::Success { ok: true, value } => Ok(value),
            Reply::Failure { ok: false, error } => {
                // Error text is untrusted and can include credential material.
                drop(error);
                Err(Error::Host(
                    "payment protocol helper rejected the request".into(),
                ))
            }
            _ => Err(Error::Internal(
                "payment helper returned an invalid response".into(),
            )),
        }
    };
    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(60), operation) => result.unwrap_or_else(|_| Err(Error::Host("payment helper timed out".into()))),
        _ = &mut cancelled => Err(Error::Host("payment helper request cancelled".into())),
        _ = stopping.changed() => Err(stopped()),
    };
    // The supervisor owns this task: requester cancellation cannot drop cleanup.
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let stopped = child.kill().await;
        let joined = child.wait().await;
        stopped.map_err(|_| Error::Internal("payment helper stop failed".into()))?;
        joined.map_err(|_| Error::Internal("payment helper join failed".into()))?;
    }
    result
}

fn stopped() -> Error {
    Error::Host("payment helper is shutting down".into())
}
