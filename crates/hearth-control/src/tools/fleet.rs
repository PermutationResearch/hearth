//! Coordinator-only controls. Infrastructure and credentials are operator-owned.
use super::{Class, Replay, Spec};
use serde_json::json;

pub(super) fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "fleet_create".into(),
            description: "Create a fleet coordinated by this thread for independent coding tasks in one repository. Hearth's configured disposable runtime owns execution; you cannot select its backend or credentials. Every configured check must pass before Hearth merges proposals sequentially. This call requires a person's approval because admitted work can spend resources. Queue existing machine tasks with fleet_enqueue after creation.".into(),
            parameters: json!({"type":"object","additionalProperties":false,
            "required":["repo","target_ref","verify"],"properties":{
                "repo":{"type":"string","minLength":1,"maxLength":4096,"description":"Absolute repository path on this thread's canonical machine."},
                "target_ref":{"type":"string","minLength":12,"description":"Full branch ref, for example refs/heads/main."},
                "verify":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string","minLength":1,"maxLength":16384},"description":"Check scripts run in the isolated combined candidate before publication."},
                "max_parallel":{"type":"integer","minimum":1,"maximum":4,"default":2},
                "max_attempts":{"type":"integer","minimum":1,"maximum":10,"default":2},
                "timeout_secs":{"type":"integer","minimum":1,"maximum":86400,"default":3600}
            }}),
            class: Class::Outside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
        Spec {
            name: "fleet_enqueue".into(),
            description: "Queue an existing machine task into a fleet owned by this coordinator thread. Declare repository-relative files or directories the worker may change; use * for the whole repository. Independent scopes may run concurrently; overlapping scopes and dependencies are scheduled by Hearth. This call requires a person's approval because it admits resource spending.".into(),
            parameters: json!({"type":"object","additionalProperties":false,"required":["run","task","paths"],"properties":{
                "run":{"type":"string","format":"uuid","description":"A fleet created by this coordinator thread."},
                "task":{"type":"integer","minimum":1},
                "paths":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"string","minLength":1,"maxLength":4096}}
            }}),
            class: Class::Outside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
        Spec {
            name: "fleet_status".into(),
            description: "Read this coordinator's fleet records: tasks, worker attempts, proposals, verification, integration and cleanup. Supply run for one of this thread's fleets, or omit it to list this thread's fleets. A submitted proposal or stopped worker is not proof of successful integration.".into(),
            parameters: json!({"type":"object","additionalProperties":false,"properties":{
                "run":{"type":"string","format":"uuid"}
            }}),
            class: Class::Inside,
            changes: false,
            machine: false,
            replay: Replay::Safe,
        },
        Spec {
            name: "fleet_cancel".into(),
            description: "Request cancellation of a fleet owned by this coordinator thread. New dispatch is fenced; workers and uncertain effects still require supervised cleanup. Cancellation does not prove a worker stopped or that its artifacts were retained.".into(),
            parameters: json!({"type":"object","additionalProperties":false,"required":["run"],"properties":{
                "run":{"type":"string","format":"uuid"}
            }}),
            class: Class::Inside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
        Spec {
            name: "fleet_complete".into(),
            description: "Seal this coordinator's fleet after every queued task has been verified and integrated. Refuses empty or unfinished fleets and prevents further enqueues. Worker cleanup remains independently visible.".into(),
            parameters: json!({"type":"object","additionalProperties":false,"required":["run"],"properties":{"run":{"type":"string","format":"uuid"}}}),
            class: Class::Inside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
    ]
}
