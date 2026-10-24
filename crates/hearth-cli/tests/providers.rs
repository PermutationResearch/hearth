//! Public CLI contracts: parser -> authenticated HTTP payload and safe output.
//! Each process owns its config directory; no ambient login or global env edits.
mod common;

use common::{Config, call};
use serde_json::{Value, json};

#[test]
fn thread_provider_and_managed_model_are_independent_explicit_choices() {
    let (_, request) = call(
        &[
            "thread",
            "new",
            "acme/dev",
            "task",
            "--provider",
            "codex",
            "--model",
            "managed-route",
        ],
        json!({"id":"t1"}),
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/machines/dev/threads HTTP/1.1"
    );
    assert_eq!(
        request.body,
        json!({"message":"task", "provider":"codex", "model":"managed-route"})
    );
}

#[test]
fn legacy_thread_creation_omits_provider() {
    let (_, request) = call(
        &[
            "thread",
            "new",
            "acme/dev",
            "task",
            "--model",
            "managed-route",
        ],
        json!({"id":"t1"}),
    );
    assert_eq!(
        request.body,
        json!({"message":"task", "model":"managed-route"})
    );
}

#[test]
fn routine_add_and_edit_preserve_explicit_provider_defaults() {
    for (args, expected) in [
        (
            vec![
                "routine",
                "add",
                "acme/dev",
                "daily",
                "@daily",
                "task",
                "--provider",
                "claude_agent",
                "--model",
                "route",
            ],
            json!({"name":"daily","schedule":"@daily","message":"task","provider":"claude_agent","model":"route"}),
        ),
        (
            vec!["routine", "edit", "r1", "--provider", "builtin"],
            json!({"provider":"builtin"}),
        ),
    ] {
        let (_, request) = call(&args, json!({"id":"r1"}));
        assert_eq!(request.body, expected);
    }
}

#[test]
fn teammate_add_and_edit_preserve_explicit_provider_defaults() {
    for (args, expected) in [
        (
            vec![
                "teammate",
                "add",
                "acme/dev",
                "reviewer",
                "--brief",
                "Review work",
                "--provider",
                "codex",
                "--model",
                "route",
            ],
            json!({"handle":"reviewer","machine":"dev","brief":"Review work","provider":"codex","model":"route"}),
        ),
        (
            vec![
                "teammate",
                "edit",
                "acme",
                "reviewer",
                "--provider",
                "builtin",
            ],
            json!({"provider":"builtin"}),
        ),
    ] {
        let (_, request) = call(&args, json!({"handle":"reviewer","machine":"dev"}));
        assert_eq!(request.body, expected);
    }
}

#[test]
fn untouched_routine_and_teammate_edits_do_not_invent_a_provider() {
    for args in [
        vec!["routine", "edit", "r1", "--name", "renamed"],
        vec!["teammate", "edit", "acme", "reviewer", "--name", "renamed"],
    ] {
        let (_, request) = call(&args, json!({}));
        assert_eq!(request.body, json!({"name":"renamed"}));
    }
}

#[test]
fn provider_discovery_is_machine_scoped_authenticated_and_projects_safe_fields() {
    let (output, request) = call(
        &["provider", "list", "my team/dev box"],
        json!([
            {"id":"builtin","display_name":"Built-in","availability":{"state":"available"}},
            {"id":"codex","display_name":"Codex","availability":{"state":"disabled","reason":"Qualification pending"},"native_session_id":"private-native-session","token":"private-provider-token"}
        ]),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/my%20team/machines/dev%20box/providers HTTP/1.1"
    );
    let text = String::from_utf8(output.stdout).unwrap();
    for wanted in [
        "Built-in",
        "available",
        "Codex",
        "disabled",
        "Qualification pending",
    ] {
        assert!(text.contains(wanted), "missing {wanted}: {text}");
    }
    assert!(!text.contains("private-native-session"));
    assert!(!text.contains("private-provider-token"));
}

#[test]
fn thread_show_exposes_provider_name_without_native_binding_details() {
    let (output, _) = call(
        &["thread", "show", "t1"],
        json!({
            "id":"t1","title":"Task","state":"idle","provider":"codex","native_session_id":"private-native-session",
            "provider_binding":{"digest":"private-binding-digest","snapshot":{"native_thread_id":"private-native-thread","token":"private-provider-token"}}
        }),
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let shown: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(shown["provider"], "codex");
    assert_eq!(shown["provider_name"], "Codex");
    assert_eq!(shown["id"], "t1");
    for private in [
        "private-native-session",
        "private-native-thread",
        "private-binding-digest",
        "private-provider-token",
        "provider_binding",
    ] {
        assert!(
            !text.contains(private),
            "private binding data must not be projected"
        );
    }
}

#[test]
fn a_provider_change_is_not_a_thread_mutation_command() {
    let config = Config::new("http://127.0.0.1:9");
    let output = config.run(&["thread", "provider", "t1", "codex"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown thread command"));
}

#[test]
fn the_removed_sudo_command_and_reprovision_arguments_are_rejected_locally() {
    let config = Config::new("http://127.0.0.1:9");
    for args in [
        vec!["machine", "sudo", "acme/dev", "alice", "on"],
        vec!["machine", "reprovision-accounts", "acme/dev", "alice"],
    ] {
        let output = config.run(&args);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("unknown machine command") || error.contains("unexpected"),
            "{error}"
        );
        assert!(
            !error.contains("error sending request"),
            "invalid input must not send a request"
        );
    }
}
