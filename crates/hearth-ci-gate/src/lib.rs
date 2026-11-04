//! Decides whether a CI machine runs the job it was handed. See "The job gate" in
//! `docs/plans/github-actions-runner.md`.
//!
//! GitHub, not Hearth, chooses which job a runner takes, and scale set messages do
//! not say whether a pull request came from a fork. So the guest decides, from the
//! event file the runner writes before any step runs. A job's steps cannot change
//! what this reads, because they have not started. Anything not understood is
//! refused.

use std::fmt;

use serde_json::Value;

/// Events allowed by default. Comment and review events, and `workflow_run`, are
/// not: such a workflow can check out pull request code while running with the
/// repository's own secrets.
pub const ALLOWED_EVENTS: &[&str] = &[
    "push",
    "pull_request",
    "merge_group",
    "workflow_dispatch",
    "schedule",
    "release",
];

/// Why a job does not run. The text reaches the job's log, so it names no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoEventFile,
    UnreadableEvent,
    EventNotAllowed(String),
    WrongRepository { expected: i64, found: Option<i64> },
    NotPrivate,
    ForkPullRequest(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoEventFile => f.write_str("the job has no event file"),
            Refusal::UnreadableEvent => f.write_str("the job's event file is not one JSON object"),
            Refusal::EventNotAllowed(name) => write!(f, "{name:?} events are not allowed here"),
            Refusal::WrongRepository { expected, found } => match found {
                Some(found) => write!(
                    f,
                    "this machine serves repository {expected}, and the job is from {found}"
                ),
                None => write!(
                    f,
                    "this machine serves repository {expected}, and the job names none"
                ),
            },
            Refusal::NotPrivate => f.write_str("the job's repository is not private"),
            Refusal::ForkPullRequest(from) => write!(f, "pull request from {from}"),
        }
    }
}

/// `event` is the content of `GITHUB_EVENT_PATH`.
pub fn decide(event_name: &str, event: &[u8], repository_id: i64) -> Result<(), Refusal> {
    let event = one_object(event)?;
    if !ALLOWED_EVENTS.contains(&event_name) {
        return Err(Refusal::EventNotAllowed(
            event_name.chars().take(64).collect(),
        ));
    }
    let found = positive_id(event.pointer("/repository/id"));
    if found != Some(repository_id) {
        return Err(Refusal::WrongRepository {
            expected: repository_id,
            found,
        });
    }
    if event.pointer("/repository/private") != Some(&Value::Bool(true)) {
        return Err(Refusal::NotPrivate);
    }
    // Any event carrying a pull request is held to it, whatever its name says.
    if let Some(pull_request) = event.get("pull_request").filter(|v| !v.is_null()) {
        let head = positive_id(pull_request.pointer("/head/repo/id"));
        let base = positive_id(pull_request.pointer("/base/repo/id"));
        if head.is_none() || head != base || base != Some(repository_id) {
            let from = pull_request
                .pointer("/head/repo/full_name")
                .and_then(Value::as_str)
                .unwrap_or("a deleted fork");
            return Err(Refusal::ForkPullRequest(from.chars().take(200).collect()));
        }
    }
    Ok(())
}

fn one_object(bytes: &[u8]) -> Result<Value, Refusal> {
    let mut items = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    match (items.next(), items.next()) {
        (Some(Ok(value)), None) if value.is_object() => Ok(value),
        _ => Err(Refusal::UnreadableEvent),
    }
}

fn positive_id(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|id| *id > 0)
}
