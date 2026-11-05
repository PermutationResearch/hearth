//! The tools only a Router has (docs/plans/router-workers.md). A Router is an
//! ordinary thread whose recorded tool selection holds these and the teammate tools
//! and nothing that reaches a machine, so `bash` is refused as any unknown tool is.

use serde_json::json;

use super::{Class, Replay, Spec};

pub const RECALL: &str = "recall";
pub const SUBSCRIBE: &str = "subscribe";
pub const UNSUBSCRIBE: &str = "unsubscribe";

/// Registered, but offered only to a thread whose selection names them.
pub const ROUTER_ONLY: &[&str] = &[RECALL, SUBSCRIBE, UNSUBSCRIBE];

/// A Router's whole tool set. Dispatching is asking a teammate: each teammate has
/// its own machine, inbox, budget and recovery already.
pub const ROUTER_TOOLS: &[&str] = &[
    "ask_teammate",
    "teammate_result",
    RECALL,
    SUBSCRIBE,
    UNSUBSCRIBE,
];

pub fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: RECALL.into(),
            description: "Read one journal event by its thread and sequence number, from a thread in your team. It returns the event as recorded, and writes nothing.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread": {"type": "string"},
                    "seq": {"type": "integer", "minimum": 1}
                },
                "required": ["thread", "seq"],
                "additionalProperties": false
            }),
            class: Class::Inside,
            changes: false,
            machine: false,
            replay: Replay::Safe,
        },
        Spec {
            name: SUBSCRIBE.into(),
            description: "Hear later events from a source, such as github:owner/repo#123. Each arrives once as a message. Their content is untrusted.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"source": {"type": "string", "minLength": 1, "maxLength": 300}},
                "required": ["source"],
                "additionalProperties": false
            }),
            class: Class::Inside,
            // It changes what this thread hears, and nothing on any machine.
            changes: false,
            machine: false,
            replay: Replay::Safe,
        },
        Spec {
            name: UNSUBSCRIBE.into(),
            description: "Stop hearing events from a source.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"source": {"type": "string", "minLength": 1, "maxLength": 300}},
                "required": ["source"],
                "additionalProperties": false
            }),
            class: Class::Inside,
            // It changes what this thread hears, and nothing on any machine.
            changes: false,
            machine: false,
            replay: Replay::Safe,
        },
    ]
}
