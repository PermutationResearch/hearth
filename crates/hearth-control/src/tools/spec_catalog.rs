//! Project contracts are retained observations, not another agent memory store.
use super::{Class, Replay, Spec};
use serde_json::json;

pub(super) fn definitions() -> Vec<Spec> {
    [
        ("spec_refresh", "Explicitly read project SPEC.md and docs/specs Markdown from this workspace and retain a validated contract graph. Use before work that changes a documented contract and after editing specs. Only reads files; does not execute project code. Other spec tools read the retained snapshot.", json!({}), vec![], true),
        ("spec_list", "List project contracts from the retained snapshot. Check the timestamp; call spec_refresh explicitly after project files change.", json!({}), vec![], false),
        ("spec_get", "Read one retained project contract by exact ID, including its source path, content hash, metadata and Markdown body. Consult relevant contracts before changing boundaries or behavior.", json!({"id":{"type":"string","maxLength":256}}), vec!["id"], false),
        ("spec_search", "Search retained project contract titles, metadata and bodies. Refresh explicitly when files changed; this does not open a machine session.", json!({"query":{"type":"string","maxLength":256}}), vec!["query"], false),
        ("spec_graph", "Read a bounded graph of retained project contracts and dependencies. Optional exact ID selects its neighborhood, depth defaults to four.", json!({"id":{"type":"string","maxLength":256},"depth":{"type":"integer","minimum":0,"maximum":16,"default":4}}), vec![], false),
        ("spec_validate", "List duplicate IDs, missing links, malformed contracts and cycles in the retained project spec snapshot. Does not certify code or publish anything.", json!({}), vec![], false),
    ].into_iter().map(|(name, description, properties, required, machine)| Spec {
        name: name.into(), description: description.into(), parameters:json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
        class:Class::Inside, changes:false, machine, replay:Replay::Safe,
    }).collect()
}
