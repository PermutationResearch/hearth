//! Piece 0's proof: take one real job through a scale set and hand it to GitHub's
//! runner, in a plain process. Needs a private test repository, a GitHub App
//! installed on it, and an unpacked runner. See `conformance/live-job.md`.
//!
//! ```text
//! HEARTH_ACTIONS_TARGET=https://github.com/acme/app
//! HEARTH_ACTIONS_CLIENT_ID=Iv1....
//! HEARTH_ACTIONS_INSTALLATION=123
//! HEARTH_ACTIONS_KEY_FILE=/path/to/key.pem        # mode 0600
//! HEARTH_ACTIONS_LABEL=hearth-spike
//! HEARTH_ACTIONS_RUNNER_DIR=/path/to/actions-runner
//! cargo run -p hearth-actions --example one_job
//! ```

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use hearth_actions::{
    Client, ClientConfig, JobEvent, MessageId, NewScaleSet, RequestId, RetryOptions, Secret, Target,
};

type Failure = Box<dyn std::error::Error + Send + Sync>;

fn env(name: &str) -> Result<String, Failure> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

fn read_key(path: &str) -> Result<Secret, Failure> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(format!("{path} is readable by others (mode {:o})", mode & 0o777).into());
    }
    Ok(Secret::new(std::fs::read_to_string(path)?))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Failure> {
    let label = env("HEARTH_ACTIONS_LABEL")?;
    let runner_dir = env("HEARTH_ACTIONS_RUNNER_DIR")?;
    let client = Client::new(ClientConfig {
        target: Target::parse(&env("HEARTH_ACTIONS_TARGET")?)?,
        client_id: env("HEARTH_ACTIONS_CLIENT_ID")?,
        installation_id: env("HEARTH_ACTIONS_INSTALLATION")?.parse()?,
        private_key_pem: read_key(&env("HEARTH_ACTIONS_KEY_FILE")?)?,
        system: "hearth".into(),
        subsystem: "one-job-example".into(),
        api_base: None,
        retry: RetryOptions::default(),
    })?;

    let group = client.runner_group("default").await?;
    let set = match client.scale_set(group.id, &label).await? {
        Some(set) => set,
        None => {
            client
                .create_scale_set(&NewScaleSet {
                    name: label.clone(),
                    runner_group: group.id,
                    labels: vec![label.clone()],
                })
                .await?
        }
    };
    let owner = format!("hearth-one-job-{}", std::process::id());
    let session = client.open_session(set.id, &owner).await?;
    println!(
        "session open on scale set {} ({label}); waiting for a job",
        set.id
    );

    let outcome = serve_one(&client, &session, set.id, &runner_dir).await;
    // Let go of the scale set whatever happened, and report both.
    let closed = session.close().await;
    let result = outcome?;
    closed?;
    println!("job finished: {result}");
    if result == "succeeded" {
        Ok(())
    } else {
        Err(format!("the job's result was {result}").into())
    }
}

async fn serve_one(
    client: &Client,
    session: &hearth_actions::Session,
    set: hearth_actions::ScaleSetId,
    runner_dir: &str,
) -> Result<String, Failure> {
    let mut last: Option<MessageId> = None;
    let mut runner: Option<tokio::process::Child> = None;
    let mut offered_at: Option<Instant> = None;
    loop {
        let Some(message) = session.get_message(last, 1).await? else {
            continue;
        };
        println!(
            "message {}: assigned={:?} events={}",
            message.id,
            message.statistics.map(|s| s.total_assigned_jobs),
            message.events.len()
        );
        let offered: Vec<RequestId> = message
            .events
            .iter()
            .filter_map(|event| match event {
                JobEvent::Available(job) => Some(job.request_id),
                _ => None,
            })
            .collect();
        if !offered.is_empty() {
            offered_at.get_or_insert_with(Instant::now);
            let acquired = session.acquire_jobs(&offered).await?;
            println!("acquired {acquired:?} of {offered:?}");
        }
        let assigned = message
            .statistics
            .is_some_and(|s| s.total_assigned_jobs > 0);
        if assigned && runner.is_none() {
            let name = format!("hearth-{}", std::process::id());
            let jit = client.generate_jit_config(set, &name, "_work").await?;
            println!("starting runner {name}");
            // GitHub's own scale set example passes it this way. The runner
            // reads the variable and clears it before a job runs.
            runner = Some(
                tokio::process::Command::new(format!("{runner_dir}/run.sh"))
                    .current_dir(runner_dir)
                    .env("ACTIONS_RUNNER_INPUT_JITCONFIG", jit.encoded.expose())
                    .kill_on_drop(true)
                    .spawn()?,
            );
        }
        let mut finished = None;
        for event in &message.events {
            match event {
                JobEvent::Started {
                    job, runner_name, ..
                } => {
                    let waited = offered_at.map_or(Duration::ZERO, |at| at.elapsed());
                    println!(
                        "job {:?} started on {runner_name}, {waited:.1?} after the offer",
                        job.display_name
                    );
                }
                JobEvent::Completed {
                    job,
                    result,
                    runner_name: Some(runner_name),
                    ..
                } => {
                    println!("job {:?} on {runner_name}: {result}", job.display_name);
                    finished = Some(result.clone());
                }
                JobEvent::Completed { job, result, .. } => {
                    // No runner: GitHub took the assignment back, and may offer it again.
                    println!("job {:?} handed back: {result}", job.display_name);
                }
                _ => {}
            }
        }
        session.delete_message(message.id).await?;
        last = Some(message.id);
        if let Some(result) = finished {
            if let Some(mut child) = runner.take() {
                child.wait().await?;
            }
            return Ok(result);
        }
    }
}
