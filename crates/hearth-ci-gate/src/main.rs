//! Run by a shell hook named in `ACTIONS_RUNNER_HOOK_JOB_STARTED`. A non-zero exit
//! fails the job at "Set up runner", before any of its steps.

use std::process::ExitCode;

use hearth_ci_gate::{Refusal, decide};

/// Written by the machine's start script from what arrived with the registration.
const REPOSITORY_FILE: &str = "/run/hearth-ci/repository-id";

fn run() -> Result<(), Refusal> {
    let repository_id = std::fs::read_to_string(REPOSITORY_FILE)
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .filter(|id| *id > 0)
        .ok_or(Refusal::WrongRepository {
            expected: 0,
            found: None,
        })?;
    let path = std::env::var_os("GITHUB_EVENT_PATH").ok_or(Refusal::NoEventFile)?;
    let event = std::fs::read(path).map_err(|_| Refusal::NoEventFile)?;
    let name = std::env::var("GITHUB_EVENT_NAME").unwrap_or_default();
    decide(&name, &event, repository_id)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => {
            println!("hearth-ci-gate: job allowed");
            ExitCode::SUCCESS
        }
        Err(refusal) => {
            eprintln!("hearth-ci-gate: job refused: {refusal}");
            ExitCode::FAILURE
        }
    }
}
