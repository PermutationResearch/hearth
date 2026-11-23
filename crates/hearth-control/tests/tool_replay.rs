//! The replay rule (`tools::Replay`): which tools may run again after a
//! control plane restart, and what recovery decides for a call that was cut
//! short. `thread_tools.rs` runs the rule end to end, through real restarts.

use hearth_control::tools::{self, Class, Interrupted, MAX_REPLAYS, Replay, Spec};
use serde_json::json;

/// The reviewed classification: the tools that only read (or wait). Giving
/// another tool `Replay::Safe` means changing this list, in review.
const SAFE: [&str; 17] = [
    "agent_result",
    "date",
    "fleet_status",
    "list_agents",
    "machine_status",
    "read_file",
    "spec_get",
    "spec_graph",
    "spec_list",
    "spec_refresh",
    "spec_search",
    "spec_validate",
    "task_ready",
    "task_show",
    "teammate_result",
    "thread_search",
    "zoom",
];

#[test]
fn only_the_reviewed_reading_tools_run_again_after_a_restart() {
    let mut safe: Vec<&str> = tools::builtin()
        .iter()
        .filter(|s| s.replay_on_restart() == Replay::Safe)
        .map(|s| s.name)
        .collect();
    safe.sort_unstable();
    assert_eq!(safe, SAFE, "a tool's replay class changed; review it");
}

#[test]
fn no_built_in_tool_declares_safe_while_it_changes_something() {
    for spec in tools::builtin() {
        assert_eq!(
            spec.replay_on_restart(),
            spec.replay,
            "{} declares {:?} but changes something or leaves the machine",
            spec.name,
            spec.replay
        );
    }
}

#[test]
fn project_program_initialization_needs_approval_and_is_never_replayed() {
    for (name, arguments) in [
        ("bash", json!({"command": "make"})),
        ("lsp_find", json!({})),
        ("lsp_rename", json!({})),
        ("debug", json!({})),
    ] {
        let spec = tools::builtin()
            .into_iter()
            .find(|s| s.name == name)
            .unwrap();
        assert!(
            tools::needs_approval(&spec, "ask", &arguments),
            "{name} starts a program"
        );
        assert_eq!(
            tools::interrupted(Some("safe"), Some(spec.replay_on_restart()), 0),
            Interrupted::Uncertain,
            "even a formerly safe {name} needs reconciliation"
        );
    }
    // A command `read_only::command` accepts runs unasked in `ask`, but the
    // classifier decides approval only: an interrupted `bash` still never reruns.
    let bash = tools::builtin()
        .into_iter()
        .find(|s| s.name == "bash")
        .unwrap();
    assert!(!tools::needs_approval(
        &bash,
        "ask",
        &json!({"command": "cat README.md"})
    ));
}

#[test]
fn a_tool_that_changes_something_never_runs_again_whatever_it_declares() {
    let reads = Spec {
        name: "probe",
        description: "",
        parameters: json!({}),
        class: Class::Inside,
        changes: false,
        machine: false,
        replay: Replay::Safe,
    };
    assert_eq!(reads.replay_on_restart(), Replay::Safe);
    let changes = Spec {
        changes: true,
        ..reads.clone()
    };
    assert_eq!(changes.replay_on_restart(), Replay::Never);
    let outside = Spec {
        class: Class::Outside,
        ..reads
    };
    assert_eq!(outside.replay_on_restart(), Replay::Never);
}

/// Which replay recovery decided on, when it decided to run the call again.
fn replay_number(decided: Interrupted) -> Option<i64> {
    match decided {
        Interrupted::RunAgain(attempt) => Some(attempt.number()),
        _ => None,
    }
}

#[test]
fn a_safe_call_runs_again_up_to_the_limit_then_is_given_up() {
    let safe = Some(Replay::Safe);
    assert_eq!(
        replay_number(tools::interrupted(Some("safe"), safe, 0)),
        Some(1)
    );
    assert_eq!(
        replay_number(tools::interrupted(Some("safe"), safe, MAX_REPLAYS - 1)),
        Some(MAX_REPLAYS)
    );
    assert_eq!(
        tools::interrupted(Some("safe"), safe, MAX_REPLAYS),
        Interrupted::GiveUp
    );
}

#[test]
fn a_call_runs_again_only_if_it_was_safe_when_started_and_is_safe_now() {
    let cases = [
        (Some("never"), Some(Replay::Safe), "recorded never"),
        (Some("safe"), Some(Replay::Never), "never now"),
        (Some("safe"), None, "the tool no longer exists"),
    ];
    for (recorded, now, why) in cases {
        assert_eq!(
            tools::interrupted(recorded, now, 0),
            Interrupted::Uncertain,
            "{why}"
        );
    }
}

#[test]
fn a_call_started_before_classes_were_recorded_never_runs_again() {
    assert_eq!(
        tools::interrupted(None, Some(Replay::Safe), 0),
        Interrupted::Uncertain
    );
    assert_eq!(
        tools::interrupted(Some("SAFE"), Some(Replay::Safe), 0),
        Interrupted::Uncertain,
        "only the exact recorded word counts"
    );
}
