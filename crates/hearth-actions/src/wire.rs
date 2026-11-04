//! The protocol's JSON, and the types callers see.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secret::Secret;
use crate::{Error, Result};

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id!(ScaleSetId);
id!(RunnerGroupId);
id!(RunnerId);
id!(
    /// Numbers messages within a session. GitHub starts from 0.
    MessageId
);
id!(
    /// What [`crate::Session::acquire_jobs`] takes. It names one assignment of a
    /// job, so a job handed back and offered again can have a new one.
    RequestId
);

/// Reads a response the way the Go client does: field names in any case, `null`
/// as absent. Every `Deserialize` type here names its fields in lowercase.
pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> std::result::Result<T, String> {
    let value: Value = serde_json::from_slice(trim_bom(bytes)).map_err(|e| e.to_string())?;
    serde_json::from_value(normalize(value)).map_err(|e| e.to_string())
}

fn normalize(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.to_ascii_lowercase(), normalize(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        other => other,
    }
}

pub(crate) fn trim_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

/// An error body as (exception type, text to show).
pub(crate) fn error_text(body: &[u8]) -> (Option<String>, String) {
    #[derive(Deserialize)]
    struct Exception {
        #[serde(rename = "typename", default)]
        type_name: Option<String>,
        #[serde(default)]
        message: Option<String>,
    }
    match decode::<Exception>(body) {
        Ok(e) if e.type_name.is_some() || e.message.is_some() => {
            let text = e.message.unwrap_or_default();
            (e.type_name, text)
        }
        _ => (None, String::from_utf8_lossy(body).into_owned()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Statistics {
    #[serde(rename = "totalavailablejobs", default)]
    pub total_available_jobs: i64,
    #[serde(rename = "totalacquiredjobs", default)]
    pub total_acquired_jobs: i64,
    /// Jobs assigned to this scale set, waiting or running. Scale from this.
    #[serde(rename = "totalassignedjobs", default)]
    pub total_assigned_jobs: i64,
    #[serde(rename = "totalrunningjobs", default)]
    pub total_running_jobs: i64,
    #[serde(rename = "totalregisteredrunners", default)]
    pub total_registered_runners: i64,
    #[serde(rename = "totalbusyrunners", default)]
    pub total_busy_runners: i64,
    #[serde(rename = "totalidlerunners", default)]
    pub total_idle_runners: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunnerGroup {
    pub id: RunnerGroupId,
    pub name: String,
    #[serde(rename = "isdefaultgroup", default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ScaleSet {
    pub id: ScaleSetId,
    pub name: String,
    #[serde(rename = "runnergroupid", default)]
    pub runner_group_id: Option<RunnerGroupId>,
    #[serde(default)]
    pub statistics: Option<Statistics>,
}

/// A scale set to create. Runners in it never update themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScaleSet {
    pub name: String,
    pub runner_group: RunnerGroupId,
    /// What `runs-on` asks for. Empty means the scale set's name.
    pub labels: Vec<String>,
}

impl NewScaleSet {
    /// The body the Go client sends, including its zero `createdOn`.
    pub(crate) fn to_body(&self) -> Result<Vec<u8>> {
        if self.name.trim().is_empty() {
            return Err(Error::Invalid("a scale set needs a name".into()));
        }
        let labels: Vec<Value> = if self.labels.is_empty() {
            std::slice::from_ref(&self.name)
        } else {
            self.labels.as_slice()
        }
        .iter()
        .map(|name| serde_json::json!({"type": "System", "name": name}))
        .collect();
        serde_json::to_vec(&serde_json::json!({
            "name": self.name,
            "runnerGroupId": self.runner_group,
            "labels": labels,
            "RunnerSetting": {"disableUpdate": true},
            "createdOn": "0001-01-01T00:00:00Z",
        }))
        .map_err(|e| Error::Invalid(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunnerRef {
    pub id: RunnerId,
    pub name: String,
    #[serde(rename = "runnerscalesetid", default)]
    pub scale_set: Option<ScaleSetId>,
}

/// A single-use runner registration. A secret until the runner consumes it.
#[derive(Debug, Clone, Deserialize)]
pub struct JitConfig {
    pub runner: RunnerRef,
    #[serde(rename = "encodedjitconfig")]
    pub encoded: Secret,
}

#[derive(Deserialize)]
pub(crate) struct Listed<T> {
    #[serde(default)]
    pub count: i64,
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WireSession {
    #[serde(rename = "sessionid")]
    pub session_id: String,
    #[serde(rename = "messagequeueurl")]
    pub message_queue_url: String,
    #[serde(rename = "messagequeueaccesstoken")]
    pub message_queue_access_token: Secret,
    #[serde(default)]
    pub statistics: Option<Statistics>,
}

/// What a job message says about the job. GitHub's times are kept as sent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Job {
    #[serde(rename = "runnerrequestid")]
    pub request_id: RequestId,
    #[serde(rename = "repositoryname", default)]
    pub repository: String,
    #[serde(rename = "ownername", default)]
    pub owner: String,
    #[serde(rename = "jobid", default)]
    pub job_id: String,
    #[serde(rename = "jobworkflowref", default)]
    pub workflow_ref: String,
    #[serde(rename = "jobdisplayname", default)]
    pub display_name: String,
    #[serde(rename = "workflowrunid", default)]
    pub workflow_run_id: i64,
    #[serde(rename = "eventname", default)]
    pub event_name: String,
    #[serde(rename = "requestlabels", default)]
    pub labels: Vec<String>,
    #[serde(rename = "queuetime", default)]
    pub queue_time: Option<String>,
}

/// One thing GitHub says about a job, in the order it said them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEvent {
    /// Offered. It stays unassigned until acquired.
    Available(Job),
    Assigned(Job),
    Started {
        job: Job,
        runner_id: RunnerId,
        runner_name: String,
    },
    /// `result` is GitHub's own word. `canceled` on a job with no runner means the
    /// assignment was taken back, and the job may be offered again.
    Completed {
        job: Job,
        result: String,
        runner_id: Option<RunnerId>,
        runner_name: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub statistics: Option<Statistics>,
    pub events: Vec<JobEvent>,
    /// Job messages of a type this crate does not know, skipped as the Go client
    /// skips them.
    pub unknown_events: usize,
}

/// Parses a 200 response from the message queue.
pub fn parse_message(bytes: &[u8]) -> std::result::Result<Message, String> {
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "messageid")]
        id: MessageId,
        #[serde(rename = "messagetype", default)]
        message_type: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        statistics: Option<Statistics>,
    }
    #[derive(Deserialize)]
    struct Runner {
        #[serde(rename = "runnerid", default)]
        id: Option<RunnerId>,
        #[serde(rename = "runnername", default)]
        name: Option<String>,
        #[serde(default)]
        result: Option<String>,
    }

    let envelope: Envelope = decode(bytes)?;
    if envelope.message_type != "RunnerScaleSetJobMessages" {
        return Err(format!(
            "unsupported message type: {:?}",
            envelope.message_type
        ));
    }
    let batch: Vec<Value> = if envelope.body.is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&envelope.body).map_err(|e| format!("batched messages: {e}"))?
    };

    let mut events = Vec::with_capacity(batch.len());
    let mut unknown_events = 0;
    for item in batch {
        let item = normalize(item);
        let kind = item
            .get("messagetype")
            .and_then(Value::as_str)
            .ok_or("job message has no type")?
            .to_string();
        if !matches!(
            kind.as_str(),
            "JobAvailable" | "JobAssigned" | "JobStarted" | "JobCompleted"
        ) {
            unknown_events += 1;
            continue;
        }
        let job: Job = serde_json::from_value(item.clone()).map_err(|e| format!("{kind}: {e}"))?;
        let runner: Runner = serde_json::from_value(item).map_err(|e| format!("{kind}: {e}"))?;
        events.push(match kind.as_str() {
            "JobAvailable" => JobEvent::Available(job),
            "JobAssigned" => JobEvent::Assigned(job),
            "JobStarted" => JobEvent::Started {
                job,
                runner_id: runner.id.ok_or("JobStarted has no runner id")?,
                runner_name: runner.name.ok_or("JobStarted has no runner name")?,
            },
            _ => JobEvent::Completed {
                job,
                result: runner.result.unwrap_or_default(),
                // GitHub sends 0 and "" for a job no runner took.
                runner_id: runner.id.filter(|id| id.0 != 0),
                runner_name: runner.name.filter(|name| !name.is_empty()),
            },
        });
    }
    Ok(Message {
        id: envelope.id,
        statistics: envelope.statistics,
        events,
        unknown_events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn envelope(body: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "messageId": 5,
            "messageType": "RunnerScaleSetJobMessages",
            "body": body,
        }))
        .unwrap()
    }

    #[test]
    fn events_keep_the_order_github_sent() {
        let body = r#"[
          {"messageType":"JobCompleted","runnerRequestId":1,"result":"canceled","runnerId":0,"runnerName":""},
          {"messageType":"JobAvailable","runnerRequestId":2},
          {"messageType":"JobStarted","runnerRequestId":3,"runnerId":9,"runnerName":"r9"}
        ]"#;
        let message = parse_message(&envelope(body)).unwrap();
        let ids: Vec<i64> = message
            .events
            .iter()
            .map(|e| match e {
                JobEvent::Available(j) | JobEvent::Assigned(j) => j.request_id.0,
                JobEvent::Started { job, .. } | JobEvent::Completed { job, .. } => job.request_id.0,
            })
            .collect();
        assert_eq!(ids, [1, 2, 3]);
    }

    #[test]
    fn a_job_no_runner_took_has_no_runner() {
        let body = r#"[{"messageType":"JobCompleted","runnerRequestId":1,"result":"canceled","runnerId":0,"runnerName":""}]"#;
        let message = parse_message(&envelope(body)).unwrap();
        let JobEvent::Completed {
            runner_id,
            runner_name,
            result,
            ..
        } = &message.events[0]
        else {
            panic!("expected Completed: {message:?}");
        };
        assert_eq!((*runner_id, runner_name.as_deref()), (None, None));
        assert_eq!(result, "canceled");
    }

    #[test]
    fn field_names_match_in_any_case_and_null_is_absent() {
        let bytes = br#"{"MESSAGEID":5,"MessageType":"RunnerScaleSetJobMessages","Body":null,
            "STATISTICS":{"TotalAssignedJobs":3,"totalRunningJobs":null}}"#;
        let message = parse_message(bytes).unwrap();
        let statistics = message.statistics.unwrap();
        assert_eq!(statistics.total_assigned_jobs, 3);
        assert_eq!(statistics.total_running_jobs, 0);
    }

    #[test]
    fn a_byte_order_mark_is_ignored() {
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        bytes.extend(envelope("[]"));
        assert_eq!(parse_message(&bytes).unwrap().id, MessageId(5));
    }

    #[test]
    fn an_unknown_job_type_is_counted_and_skipped() {
        let body =
            r#"[{"messageType":"JobFuture"},{"messageType":"JobAvailable","runnerRequestId":2}]"#;
        let message = parse_message(&envelope(body)).unwrap();
        assert_eq!((message.unknown_events, message.events.len()), (1, 1));
    }

    #[test]
    fn unusable_messages_are_errors() {
        let wrong_type = br#"{"messageId":1,"messageType":"Other"}"#;
        assert!(
            parse_message(wrong_type)
                .unwrap_err()
                .contains("unsupported")
        );
        assert!(parse_message(b"not json").is_err());
        let started_without_runner = r#"[{"messageType":"JobStarted","runnerRequestId":1}]"#;
        assert!(
            parse_message(&envelope(started_without_runner))
                .unwrap_err()
                .contains("runner id")
        );
    }

    #[test]
    fn the_create_body_is_what_the_go_client_sends() {
        let new = NewScaleSet {
            name: "hearth".into(),
            runner_group: RunnerGroupId(1),
            labels: vec![],
        };
        let body: Value = serde_json::from_slice(&new.to_body().unwrap()).unwrap();
        assert_eq!(body["labels"][0]["name"], "hearth");
        assert_eq!(body["RunnerSetting"]["disableUpdate"], true);
    }

    proptest! {
        #[test]
        fn parsing_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_message(&bytes);
        }

        #[test]
        fn parsing_arbitrary_batches_never_panics(body in ".{0,256}") {
            let _ = parse_message(&envelope(&body));
        }
    }
}
