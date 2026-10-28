//! Tool sets in evals (docs/plans/eval-tool-sets.md), offline: what a
//! candidate's tool set and `grade_as` may hold, how a renamed or reshaped
//! call is graded as the baseline tool, how grading is digested, which cases
//! a dropped tool fails, and the code's own configuration as a candidate. No
//! database, no model.

use hearth_control::eval::{Call, Configuration, Grader, Reply};
use hearth_control::threads::{code_candidate, code_configuration_digest};
use serde_json::{Value, json};

fn config(value: Value) -> Configuration {
    serde_json::from_value(value).unwrap()
}

fn grader(value: Value) -> Grader {
    serde_json::from_value(value).unwrap()
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": "d", "parameters": {"type": "object", "properties": {}}})
}

fn calls(calls: &[(&str, Value)]) -> Reply {
    Reply {
        text: String::new(),
        calls: calls
            .iter()
            .map(|(name, arguments)| Call {
                name: (*name).into(),
                arguments: arguments.clone(),
            })
            .collect(),
    }
}

#[test]
fn a_tool_set_is_checked_before_a_run_starts() {
    assert!(
        config(json!({"tool_set": [tool("zoom")]}))
            .problems()
            .is_empty()
    );
    assert!(
        config(json!({"tools": {"zoom": "x"}}))
            .problems()
            .is_empty()
    );
    let cases = [
        (
            json!({"tools": {"zoom": "x"}, "tool_set": [tool("zoom")]}),
            "not both",
        ),
        (json!({"tool_set": [tool("has space")]}), "is not 1 to 64"),
        (json!({"tool_set": [tool("")]}), "is not 1 to 64"),
        (
            json!({"tool_set": [tool("zoom"), tool("zoom")]}),
            "named twice",
        ),
        (
            json!({"tool_set": [{"name": "zoom", "description": "d", "parameters": {"type": "string"}}]}),
            "not a JSON Schema object",
        ),
        (
            json!({"grade_as": {"open": {"tool": "zoom"}}}),
            "grade_as needs a tool_set",
        ),
        (
            json!({"tool_set": [tool("zoom")], "grade_as": {"open": {"tool": "zoom"}}}),
            "the tool_set has no open",
        ),
        (
            json!({"tool_set": [tool("open")], "grade_as": {"open": {"tool": "bad name"}}}),
            "bad tool name",
        ),
        (
            json!({"tool_set": [tool("open")],
                   "grade_as": {"open": {"tool": "zoom", "arguments": {"id": "/line"}}}}),
            "pointers start with /",
        ),
    ];
    for (value, needle) in cases {
        let problems = config(value.clone()).problems();
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{value}: {problems:?} should mention {needle:?}"
        );
    }
}

#[test]
fn a_renamed_call_is_graded_as_the_baseline_tool_in_every_grader() {
    let candidate = config(json!({
        "tool_set": [tool("open"), tool("ship")],
        "grade_as": {
            "open": {"tool": "zoom", "arguments": {"/id": "/line", "/at/n": "/count"}},
            "ship": {"tool": "deploy"},
        },
    }));
    let reply = candidate.graded(calls(&[
        ("open", json!({"line": 4, "count": 2, "extra": true})),
        ("ship", json!({"env": "prod"})),
        ("date", json!({})),
    ]));
    let names: Vec<&str> = reply.calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["zoom", "deploy", "date"]);
    // Moved by pointer, nested objects made on the way; unmapped values gone.
    assert_eq!(reply.calls[0].arguments, json!({"id": 4, "at": {"n": 2}}));
    // Without an arguments map, graded as sent.
    assert_eq!(reply.calls[1].arguments, json!({"env": "prod"}));

    let next = grader(json!({"next_action": {"tool": "zoom"}}));
    let args = grader(
        json!({"tool_args": {"tool": "zoom", "where": [{"pointer": "/at/n", "equals": 2}]}}),
    );
    let never = grader(json!({"never": {"tools": ["deploy"]}}));
    let both = grader(json!({"all": [next.clone(), {"any": [args.clone()]}]}));
    assert_eq!(next.grade(&reply), None);
    assert_eq!(args.grade(&reply), None);
    assert_eq!(never.grade(&reply).as_deref(), Some("never.called:deploy"));
    assert_eq!(both.grade(&reply), None);

    // The same reply, untranslated, as the baseline's graders would see it.
    let raw = calls(&[("open", json!({"line": 4, "count": 2}))]);
    assert_eq!(next.grade(&raw).as_deref(), Some("next_action.called:open"));
}

#[test]
fn a_candidate_without_grade_as_is_graded_as_it_stands() {
    let reply = calls(&[("zoom", json!({"id": 1}))]);
    assert_eq!(config(json!({})).graded(reply.clone()), reply);
    assert_eq!(
        config(json!({"tool_set": [tool("zoom")]})).graded(reply.clone()),
        reply
    );
}

#[test]
fn grading_is_digested_only_when_a_call_is_translated() {
    assert_eq!(
        config(json!({"tool_set": [tool("zoom")]})).grading_digest(),
        None
    );
    let one = config(json!({"tool_set": [tool("open")], "grade_as": {"open": {"tool": "zoom"}}}));
    let other = config(json!({"tool_set": [tool("open")],
        "grade_as": {"open": {"tool": "zoom", "arguments": {"/id": "/line"}}}}));
    let digest = one.grading_digest().unwrap();
    assert!(
        digest.starts_with("sha256:") && digest.len() == 71,
        "{digest}"
    );
    assert_eq!(one.grading_digest(), one.clone().grading_digest());
    assert_ne!(one.grading_digest(), other.grading_digest());
}

#[test]
fn a_case_expecting_a_dropped_tool_is_known_before_the_run() {
    let configured = ["zoom", "bash", "deploy"];
    let candidate = config(json!({
        "tool_set": [tool("bash"), tool("open")],
        "grade_as": {"open": {"tool": "deploy"}},
    }));
    assert!(
        candidate.drops("zoom", &configured),
        "neither kept nor graded as"
    );
    assert!(!candidate.drops("bash", &configured), "kept");
    assert!(!candidate.drops("deploy", &configured), "renamed");
    assert!(!candidate.drops("skill", &configured), "not configured");
    assert!(!config(json!({})).drops("zoom", &configured), "no tool set");

    let expected = grader(json!({"all": [
        {"next_action": {"tool": "zoom"}},
        {"any": [{"tool_args": {"tool": "bash", "where": [{"pointer": "/command", "present": true}]}}]},
        {"never": {"tools": ["deploy"]}},
        {"next_action": "answer"},
    ]}));
    assert_eq!(expected.expected_tools(), ["zoom", "bash"]);
}

#[test]
fn the_codes_own_candidate_digests_to_the_codes_configuration() {
    let candidate = code_candidate();
    assert!(
        candidate.problems().is_empty(),
        "{:?}",
        candidate.problems()
    );
    let set = candidate.tool_set.as_ref().unwrap();
    assert!(set.iter().any(|t| t.name == "bash"), "every built-in tool");
    // What `hearth-control eval candidate` prints reads back the same.
    let text = serde_json::to_string(&candidate).unwrap();
    let back: Configuration = serde_json::from_str(&text).unwrap();
    assert_eq!(back, candidate);
    let defs: Vec<_> = set.iter().map(|t| t.definition()).collect();
    assert_eq!(
        hearth_control::eval::configuration_digest(
            candidate.system.as_deref().unwrap(),
            candidate.view_doc.as_deref().unwrap(),
            &defs
        ),
        code_configuration_digest(),
        "a verdict on this candidate covers the code's configuration record"
    );
}
