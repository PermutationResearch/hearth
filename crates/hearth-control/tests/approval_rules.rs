//! Team approval rules (docs/plans/approval-rules.md, phase 1): the decision
//! function and both matchers (pure), then rules in real threads (real
//! PostgreSQL and the test sshd), their API and their storage.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::approval_rules::{self, Decision, NewRule, Rule};
use hearth_control::tools::{self, Admission, Class, Replay, Spec};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

// ---- the decision function ---------------------------------------------------

fn rule(id: i64, decision: Decision, tool: &str, command: Option<&str>) -> Rule {
    Rule {
        id,
        decision,
        tool: tool.into(),
        command: command.map(|c| c.split(' ').map(str::to_owned).collect()),
        reason: format!("rule {id}"),
    }
}

fn builtin(name: &str) -> Spec {
    tools::builtin()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no built-in tool {name}"))
}

fn outside() -> Spec {
    Spec {
        name: "deploy",
        description: "Deploy.",
        parameters: json!({"type": "object"}),
        class: Class::Outside,
        changes: true,
        machine: false,
        replay: Replay::Never,
    }
}

fn bash(command: &str) -> Value {
    json!({"command": command})
}

/// What `decide` gives, as a word and the rule's id.
type Verdict = (&'static str, Option<i64>);

/// One row of the decision table: its label, the call (tool, mode,
/// arguments), the team's rules, and the verdict it should get.
type Case = (&'static str, Spec, &'static str, Value, Vec<Rule>, Verdict);

fn verdict(a: Admission<'_>) -> Verdict {
    match a {
        Admission::Run => ("run", None),
        Admission::Wait(rule) => ("wait", rule.map(|r| r.id)),
        Admission::Refuse(rule) => ("refuse", Some(rule.id)),
    }
}

#[test]
fn every_mode_class_and_rule_combination_is_decided_in_order() {
    use Decision::*;
    let touch = || bash("touch made.txt");
    let cases: Vec<Case> = vec![
        // No rules at all: today's behaviour.
        (
            "no rules, auto, inside",
            builtin("bash"),
            "auto",
            touch(),
            vec![],
            ("run", None),
        ),
        (
            "no rules, ask, a change",
            builtin("bash"),
            "ask",
            touch(),
            vec![],
            ("wait", None),
        ),
        (
            "no rules, ask, a read",
            builtin("read_file"),
            "ask",
            json!({"path": "a"}),
            vec![],
            ("run", None),
        ),
        (
            "no rules, auto, outside",
            outside(),
            "auto",
            json!({}),
            vec![],
            ("wait", None),
        ),
        // Deny beats allow and ask, whichever is older.
        (
            "deny over an older allow",
            builtin("bash"),
            "ask",
            touch(),
            vec![
                rule(1, Allow, "bash", Some("touch")),
                rule(2, Deny, "bash", Some("touch")),
            ],
            ("refuse", Some(2)),
        ),
        (
            "deny over a newer allow",
            builtin("bash"),
            "auto",
            touch(),
            vec![
                rule(1, Deny, "bash", Some("touch")),
                rule(2, Allow, "bash", Some("touch")),
            ],
            ("refuse", Some(1)),
        ),
        (
            "deny over ask",
            builtin("bash"),
            "auto",
            touch(),
            vec![
                rule(1, Ask, "bash", Some("touch")),
                rule(2, Deny, "bash", None),
            ],
            ("refuse", Some(2)),
        ),
        // Ask holds even in auto, and over an allow.
        (
            "ask in auto",
            builtin("bash"),
            "auto",
            bash("git push origin main"),
            vec![rule(7, Ask, "bash", Some("git push"))],
            ("wait", Some(7)),
        ),
        (
            "ask over allow",
            builtin("bash"),
            "ask",
            touch(),
            vec![
                rule(1, Allow, "bash", None),
                rule(2, Ask, "bash", Some("touch")),
            ],
            ("wait", Some(2)),
        ),
        // An outside tool waits whatever allows it; a deny still refuses it.
        (
            "outside with an allow",
            outside(),
            "auto",
            json!({}),
            vec![rule(1, Allow, "deploy", None)],
            ("wait", None),
        ),
        (
            "outside with a deny",
            outside(),
            "auto",
            json!({}),
            vec![rule(3, Deny, "deploy", None)],
            ("refuse", Some(3)),
        ),
        // Allow skips the wait in ask, and only for its own tool.
        (
            "allow in ask",
            builtin("bash"),
            "ask",
            touch(),
            vec![rule(1, Allow, "bash", Some("touch"))],
            ("run", None),
        ),
        (
            "a whole-tool allow in ask",
            builtin("write_file"),
            "ask",
            json!({"path": "a", "content": "b"}),
            vec![rule(1, Allow, "write_file", None)],
            ("run", None),
        ),
        (
            "an allow for another tool",
            builtin("bash"),
            "ask",
            touch(),
            vec![rule(1, Allow, "write_file", None)],
            ("wait", None),
        ),
        (
            "an allow for other words",
            builtin("bash"),
            "ask",
            bash("mkdir x"),
            vec![rule(1, Allow, "bash", Some("touch"))],
            ("wait", None),
        ),
        // A read-only command needs no rule of its own in an allowed chain.
        (
            "an allowed chain with a command that only reads",
            builtin("bash"),
            "ask",
            bash("make check && cat build.log"),
            vec![rule(1, Allow, "bash", Some("make check"))],
            ("run", None),
        ),
        (
            "an allowed chain with a change no rule allows",
            builtin("bash"),
            "ask",
            bash("make check && mkdir out"),
            vec![rule(1, Allow, "bash", Some("make check"))],
            ("wait", None),
        ),
        // Whole-tool rules cover every call of their tool.
        (
            "deny a tool",
            builtin("debug"),
            "auto",
            json!({}),
            vec![rule(4, Deny, "debug", None)],
            ("refuse", Some(4)),
        ),
        (
            "ask before every subagent",
            builtin("spawn_agent"),
            "auto",
            json!({"task": "x"}),
            vec![rule(5, Ask, "spawn_agent", None)],
            ("wait", Some(5)),
        ),
        (
            "a rule for another tool changes nothing",
            builtin("bash"),
            "auto",
            touch(),
            vec![rule(6, Deny, "write_file", None)],
            ("run", None),
        ),
    ];
    let mut wrong = Vec::new();
    for (label, spec, mode, arguments, rules, want) in &cases {
        let got = verdict(tools::decide(spec, mode, arguments, rules));
        if got != *want {
            wrong.push(format!("{label}: expected {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "decisions:\n{}", wrong.join("\n"));
}

#[test]
fn with_no_rules_decide_is_exactly_needs_approval() {
    for spec in tools::builtin().into_iter().chain([outside()]) {
        for mode in ["auto", "ask"] {
            for arguments in [bash("touch a"), bash("cat a"), json!({"path": "a"})] {
                let waits = tools::needs_approval(&spec, mode, &arguments);
                let got = verdict(tools::decide(&spec, mode, &arguments, &[]));
                assert_eq!(
                    got,
                    (if waits { "wait" } else { "run" }, None),
                    "{} in {mode} with {arguments}",
                    spec.name
                );
            }
        }
    }
}

// ---- matching ----------------------------------------------------------------

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_owned).collect()
}

/// Does a deny rule with these words refuse this command?
fn denied(rule_words: &str, command: &str) -> bool {
    let rules = [rule(1, Decision::Deny, "bash", Some(rule_words))];
    approval_rules::first(&rules, Decision::Deny, "bash", &bash(command)).is_some()
}

/// Do allow rules with these words let this command run?
fn allowed(rule_words: &[&str], command: &str) -> bool {
    let rules: Vec<Rule> = rule_words
        .iter()
        .enumerate()
        .map(|(i, w)| rule(i as i64 + 1, Decision::Allow, "bash", Some(w)))
        .collect();
    approval_rules::allows(&rules, "bash", &bash(command))
}

#[test]
fn a_prefix_matches_the_first_words_only() {
    assert!(denied("git push", "git push"));
    assert!(denied("git push", "git push origin main"));
    assert!(!denied("git push", "git pushx"));
    assert!(!denied("git push", "echo git push"));
    assert!(!denied("git push", "git"));
    assert!(!denied("git push", "git status"));
    assert!(allowed(&["touch"], "touch a b"));
    assert!(!allowed(&["touch a"], "touch ab"));
}

#[test]
fn allow_needs_every_command_of_a_plain_chain() {
    assert!(allowed(&["touch"], "touch a && touch b; touch c"));
    assert!(allowed(&["touch", "mkdir"], "mkdir d && touch d/a"));
    assert!(
        !allowed(&["touch"], "touch a && mkdir b"),
        "an unmatched command in the chain stays held"
    );
    assert!(!allowed(&["touch"], "touch a | rm -rf b"));
}

#[test]
fn allow_counts_read_only_commands_in_a_chain() {
    assert!(
        allowed(&["make check"], "make check && cat build.log"),
        "a read-only command in the chain does not need a rule"
    );
    assert!(
        allowed(&["make check"], "ls build; make check | wc -l"),
        "read-only commands before and after it do not need a rule"
    );
    assert!(
        !allowed(&["make check"], "make check && rm -rf build"),
        "a change in the chain still needs a rule"
    );
    assert!(
        !allowed(&["make check"], "make check && git status"),
        "git is never read-only"
    );
}

#[test]
fn a_command_that_does_not_parse_is_never_allowed() {
    for command in [
        "touch $(whoami)",
        "touch `whoami`",
        "touch a > b",
        "FOO=1 touch a",
        "touch a &",
        "touch \"$HOME\"",
        "touch a*",
        "(touch a)",
        "touch a\nrm -rf b",
    ] {
        assert!(!allowed(&["touch"], command), "{command:?}");
    }
    // Quoted plain words do parse.
    assert!(allowed(&["touch"], "touch 'a b' \"c\""));
}

#[test]
fn deny_and_ask_find_the_words_wherever_a_command_can_start() {
    for command in [
        // a chain
        "ls; git push",
        "ls && git push",
        "ls || git push",
        "ls | git push",
        "ls & git push",
        "ls\ngit push",
        // grouping and substitutions
        "( git push )",
        "echo $(git push)",
        "echo \"$(git push origin)\"",
        "echo `git push`",
        "echo \"`git push`\"",
        "x=$(ls; git push)",
        // scripts given to a shell
        "sh -c 'git push'",
        "bash -lc \"cd x && git push\"",
        "/bin/sh -c 'echo $(git push)'",
        // wrappers and assignments
        "timeout 5 git push",
        "timeout -s KILL 5 git push",
        "nice -n 5 git push",
        "FOO=1 git push",
        "env FOO=1 BAR=2 git push",
        "nohup env git push",
        "xargs -I {} git push {}",
        // quotes and paths
        "g\"i\"t push",
        "'git' 'push'",
        "/usr/bin/git push",
        "./git push",
        // control flow
        "if git push; then :; fi",
        "for x in a; do git push; done",
        "{ git push; }",
    ] {
        assert!(denied("git push", command), "{command:?}");
    }
}

#[test]
fn deny_and_ask_do_not_match_words_that_are_only_arguments() {
    for command in [
        "echo git push",
        "echo 'git push'",
        "git pushx",
        "ls # git push",
        "grep -r 'git push' .",
    ] {
        assert!(!denied("git push", command), "{command:?}");
    }
}

// ---- adding a rule -----------------------------------------------------------

const TOOLS: &[&str] = &["bash", "write_file", "deploy"];

fn new_rule(decision: &str, tool: &str, command: Option<Vec<&str>>, reason: &str) -> NewRule {
    NewRule {
        decision: decision.into(),
        tool: tool.into(),
        command: command.map(|c| c.into_iter().map(str::to_owned).collect()),
        reason: reason.into(),
    }
}

#[test]
fn a_rule_is_checked_before_it_is_added() {
    let ok = approval_rules::check(
        &new_rule(
            "ask",
            "bash",
            Some(vec!["git", "push"]),
            "  pushes go to review ",
        ),
        TOOLS,
    )
    .unwrap();
    assert_eq!(ok.decision, Decision::Ask);
    assert_eq!(ok.command, Some(words("git push")));
    assert_eq!(ok.reason, "pushes go to review");
    assert_eq!(ok.summary(), "ask before `git push`");

    let long_word = "x".repeat(101);
    let long_reason = "y".repeat(301);
    let seventeen = vec!["w"; 17];
    for (label, bad) in [
        ("decision", new_rule("maybe", "bash", None, "r")),
        ("unknown tool", new_rule("deny", "rm", None, "r")),
        (
            "command on another tool",
            new_rule("deny", "write_file", Some(vec!["x"]), "r"),
        ),
        ("empty command", new_rule("deny", "bash", Some(vec![]), "r")),
        ("17 words", new_rule("deny", "bash", Some(seventeen), "r")),
        (
            "empty word",
            new_rule("deny", "bash", Some(vec!["git", ""]), "r"),
        ),
        (
            "long word",
            new_rule("deny", "bash", Some(vec![&long_word]), "r"),
        ),
        (
            "control character",
            new_rule("deny", "bash", Some(vec!["a\tb"]), "r"),
        ),
        ("empty reason", new_rule("deny", "bash", None, "  ")),
        ("long reason", new_rule("deny", "bash", None, &long_reason)),
        ("two-line reason", new_rule("deny", "bash", None, "a\nb")),
    ] {
        assert!(
            matches!(
                approval_rules::check(&bad, TOOLS),
                Err(hearth_control::Error::Invalid(_))
            ),
            "{label}"
        );
    }
}

// ---- in threads --------------------------------------------------------------

/// Add a rule as carol (a team admin of acme); returns its id.
async fn add(w: &World, decision: &str, tool: &str, command: Option<&str>, reason: &str) -> i64 {
    add_to(w, &w.carol, "acme", decision, tool, command, reason).await
}

async fn add_to(
    w: &World,
    token: &str,
    team: &str,
    decision: &str,
    tool: &str,
    command: Option<&str>,
    reason: &str,
) -> i64 {
    let mut body = json!({"decision": decision, "tool": tool, "reason": reason});
    if let Some(command) = command {
        body["command"] = json!(words(command));
    }
    let (status, listing) = w
        .call(
            token,
            "POST",
            &format!("/api/v1/teams/{team}/approval-rules"),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{listing}");
    listing["rules"].as_array().unwrap().last().unwrap()["id"]
        .as_i64()
        .unwrap()
}

async fn payload(w: &World, id: &str, kind: &str) -> Value {
    w.events(id)
        .await
        .into_iter()
        .find(|(k, _)| k == kind)
        .unwrap_or_else(|| panic!("no {kind}"))
        .1
}

#[tokio::test]
async fn an_ask_rule_holds_a_command_in_auto_and_names_itself() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch held.txt"})),
            Reply::text("touched").expecting("exit 0"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let rule = add(
        &w,
        "ask",
        "bash",
        Some("touch held.txt"),
        "a person checks first",
    )
    .await;
    let id = w.start("touch it", json!({"mode": "auto"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&id, "c1").await, "pending_approval");
    assert!(!w.sshd.work().join("held.txt").exists());
    let pending = payload(&w, &id, "tool.pending").await;
    assert_eq!(pending["rule"]["id"], rule, "{pending}");
    assert_eq!(pending["rule"]["decision"], "ask");
    assert_eq!(pending["rule"]["reason"], "a person checks first");
    let client = w.h.db.connect().await;
    let note: String = client
        .query_one(
            "SELECT body FROM notifications WHERE kind = 'approval' ORDER BY id DESC LIMIT 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        note.contains(&format!("rule #{rule}")) && note.contains("a person checks first"),
        "{note}"
    );

    assert_eq!(
        w.decide(&w.alice, &id, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert!(w.sshd.work().join("held.txt").exists(), "approved, it ran");
    assert_eq!(w.call_state(&id, "c1").await, "done");
}

#[tokio::test]
async fn a_deny_rule_refuses_a_command_and_the_thread_goes_on() {
    let w = world(
        vec![
            Reply::tool(
                "c1",
                "bash",
                json!({"command": "touch marker.txt; rm -rf victim"}),
            ),
            Reply::text("I will not delete it").expecting("never delete the victim"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::create_dir(w.sshd.work().join("victim")).unwrap();
    let rule = add(
        &w,
        "deny",
        "bash",
        Some("rm -rf"),
        "never delete the victim",
    )
    .await;
    let id = w.start("clean up", json!({"mode": "auto"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "the thread goes on: {thread}");
    assert_eq!(w.call_state(&id, "c1").await, "denied");
    assert!(
        !w.sshd.work().join("marker.txt").exists(),
        "nothing of the command ran"
    );
    assert!(w.sshd.work().join("victim").exists());
    let results = w.results(&id).await;
    assert_eq!(results[0]["denied"], true);
    assert_eq!(results[0]["rule"], rule);
    assert_eq!(
        results[0]["output"],
        format!("Denied by the team's rule #{rule}: never delete the victim. It did not run.")
    );
    let denied = payload(&w, &id, "tool.denied").await;
    assert_eq!(denied["rule"]["id"], rule, "{denied}");
    let kinds = w.kinds(&id).await;
    assert!(!kinds.contains(&"tool.pending".to_owned()), "{kinds:?}");
    assert!(!kinds.contains(&"tool.started".to_owned()), "{kinds:?}");
    let calls = w.calls(&id).await;
    assert!(calls[0]["decided_by"].is_null(), "no person decided it");
    assert_eq!(
        w.decide(&w.alice, &id, "c1", "approve").await,
        StatusCode::CONFLICT,
        "no one can approve it"
    );
}

#[tokio::test]
async fn an_allow_rule_runs_its_command_in_ask_and_others_still_wait() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch made.txt"})),
            Reply::tool("c2", "bash", json!({"command": "mkdir x"})).expecting("exit 0"),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    add(&w, "allow", "bash", Some("touch"), "touching files is fine").await;
    let id = w.start("make things", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&id, "c1").await, "done", "allowed, it ran");
    assert!(w.sshd.work().join("made.txt").exists());
    assert_eq!(w.call_state(&id, "c2").await, "pending_approval");
    assert!(!w.sshd.work().join("x").exists());
    let pending = payload(&w, &id, "tool.pending").await;
    assert!(pending.get("rule").is_none(), "the mode held it: {pending}");
}

#[tokio::test]
async fn a_removed_rule_stops_applying_at_the_next_call() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch a.txt"})),
            Reply::text("refused").expecting("no touching"),
            Reply::tool("c2", "bash", json!({"command": "touch a.txt"})),
            Reply::text("touched").expecting("exit 0"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let rule = add(&w, "deny", "bash", Some("touch"), "no touching").await;
    let id = w.start("touch a", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "c1").await, "denied");
    assert!(!w.sshd.work().join("a.txt").exists());

    let (status, body) = w
        .call(
            &w.carol,
            "DELETE",
            &format!("/api/v1/teams/acme/approval-rules/{rule}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "try again"})),
    )
    .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "c2").await, "done");
    assert!(w.sshd.work().join("a.txt").exists());
}

#[tokio::test]
async fn an_approval_cannot_outrun_a_later_deny() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch late.txt"})),
            Reply::text("refused after all").expecting("added while it waited"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("touch late", json!({"mode": "ask"})).await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "c1").await, "pending_approval");
    let rule = add(&w, "deny", "bash", Some("touch"), "added while it waited").await;
    assert_eq!(
        w.decide(&w.alice, &id, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "c1").await, "denied");
    assert!(!w.sshd.work().join("late.txt").exists(), "it never ran");
    assert_eq!(w.results(&id).await[0]["rule"], rule);
}

#[tokio::test]
async fn another_teams_rules_never_apply() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch free.txt"})),
            Reply::text("touched").expecting("exit 0"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let (status, body) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "other", "name": "Other"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    add_to(
        &w,
        &w.admin,
        "other",
        "deny",
        "bash",
        Some("touch"),
        "not here",
    )
    .await;
    let id = w.start("touch free", json!({"mode": "auto"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "c1").await, "done");
    assert!(w.sshd.work().join("free.txt").exists());
}

#[tokio::test]
async fn a_subagents_call_is_held_by_its_teams_ask_rule() {
    let w = world(
        vec![
            Reply::tool(
                "p1",
                "spawn_agent",
                json!({"task": "touch the child file", "title": "toucher", "wait": true}),
            ),
            Reply::tool("k1", "bash", json!({"command": "touch child.txt"}))
                .expecting("touch the child file"),
            Reply::text("the toucher waits").expecting("waits for a person"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let rule = add(&w, "ask", "bash", Some("touch"), "check touches").await;
    let parent = w.start("delegate", json!({"mode": "auto"})).await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let (_, threads) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/threads",
            None,
        )
        .await;
    let child = threads
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["parent_thread_id"] == parent.as_str())
        .expect("a child")
        .clone();
    let child_id = child["id"].as_str().unwrap();
    assert_eq!(child["state"], "waiting_approval", "{child}");
    assert_eq!(w.call_state(child_id, "k1").await, "pending_approval");
    assert!(!w.sshd.work().join("child.txt").exists());
    assert_eq!(
        payload(&w, child_id, "tool.pending").await["rule"]["id"],
        rule
    );
    assert_eq!(
        payload(&w, &parent, "agent.waiting").await["rule"]["id"],
        rule,
        "the parent sees which rule holds its child"
    );
}

// ---- the API -----------------------------------------------------------------

#[tokio::test]
async fn members_list_rules_and_only_admins_change_them() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let url = "/api/v1/teams/acme/approval-rules";
    let body =
        json!({"decision": "deny", "tool": "bash", "command": ["rm", "-rf"], "reason": "no"});

    let (status, listing) = w.call(&w.alice, "GET", url, None).await;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["rules"], json!([]));
    assert_eq!(listing["cap"], 200);
    assert_eq!(
        w.call(&w.alice, "POST", url, Some(body.clone())).await.0,
        StatusCode::FORBIDDEN,
        "a member cannot add a rule"
    );

    let id = add(&w, "deny", "bash", Some("rm -rf"), "no").await;
    let (_, listing) = w.call(&w.bob, "GET", url, None).await;
    assert_eq!(listing["used"], 1);
    assert_eq!(listing["rules"][0]["summary"], "deny `rm -rf`");
    assert!(listing["rules"][0]["created_by"].is_string(), "{listing}");
    assert_eq!(
        w.call(&w.alice, "DELETE", &format!("{url}/{id}"), None)
            .await
            .0,
        StatusCode::FORBIDDEN,
        "a member cannot remove one"
    );
    assert_eq!(
        w.call(&w.carol, "DELETE", &format!("{url}/{id}"), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.call(&w.carol, "DELETE", &format!("{url}/{id}"), None)
            .await
            .0,
        StatusCode::NOT_FOUND,
        "a rule is removed once"
    );

    // One audit row per change: which rule and its decision, never its text.
    let client = w.h.db.connect().await;
    let audits: Vec<Value> = client
        .query(
            "SELECT detail FROM audit_events WHERE action = 'team.rules' AND outcome = 'ok' ORDER BY id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        audits,
        [
            json!({"op": "add", "rule": id, "decision": "deny", "session": "web"}),
            json!({"op": "remove", "rule": id, "decision": "deny", "session": "web"}),
        ]
    );

    // Someone outside the team is refused, as for every team route.
    let dave = w.h.login("dave").await;
    assert_eq!(
        w.call(&dave, "GET", url, None).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn a_bad_rule_is_refused() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let url = "/api/v1/teams/acme/approval-rules";
    for body in [
        json!({"decision": "deny", "tool": "nope", "reason": "r"}),
        json!({"decision": "deny", "tool": "write_file", "command": ["x"], "reason": "r"}),
        json!({"decision": "deny", "tool": "bash", "command": [], "reason": "r"}),
        json!({"decision": "never", "tool": "bash", "reason": "r"}),
    ] {
        let (status, reply) = w.call(&w.carol, "POST", url, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
    }
    // The embedder's tools may be named too.
    add(&w, "ask", "deploy", None, "deploys need a second look").await;
}

#[tokio::test]
async fn a_team_keeps_at_most_200_rules() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO approval_rules (team_id, decision, tool, reason)
             SELECT t.id, 'ask', 'bash', 'rule ' || n FROM teams t, generate_series(1, 200) n
              WHERE t.slug = 'acme'",
            &[],
        )
        .await
        .unwrap();
    let (status, reply) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/approval-rules",
            Some(json!({"decision": "deny", "tool": "bash", "reason": "one more"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert!(
        reply.to_string().contains("at most 200"),
        "the reason says why: {reply}"
    );
}

// ---- storage -----------------------------------------------------------------

#[tokio::test]
async fn a_rule_never_changes_and_is_removed_once() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = add(&w, "deny", "bash", Some("rm -rf"), "no").await;
    let client = w.h.db.connect().await;
    let edit = client
        .execute(
            "UPDATE approval_rules SET reason = 'yes' WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap_err();
    assert!(
        edit.as_db_error()
            .unwrap()
            .message()
            .contains("does not change"),
        "{edit:?}"
    );
    let gone = client
        .execute("DELETE FROM approval_rules WHERE id = $1", &[&id])
        .await;
    assert!(gone.is_err(), "rows are never deleted");
    client
        .execute(
            "UPDATE approval_rules SET removed_at = clock_timestamp() WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap();
    let again = client
        .execute(
            "UPDATE approval_rules SET removed_at = clock_timestamp() WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap_err();
    assert!(
        again
            .as_db_error()
            .unwrap()
            .message()
            .contains("was removed"),
        "{again:?}"
    );
    let only_bash = client
        .execute(
            "INSERT INTO approval_rules (team_id, decision, tool, command, reason)
             SELECT id, 'deny', 'write_file', '[\"x\"]', 'r' FROM teams WHERE slug = 'acme'",
            &[],
        )
        .await;
    assert!(only_bash.is_err(), "only bash rules hold a command");
    let not_words = client
        .execute(
            "INSERT INTO approval_rules (team_id, decision, tool, command, reason)
             SELECT id, 'deny', 'bash', '[1]', 'r' FROM teams WHERE slug = 'acme'",
            &[],
        )
        .await;
    assert!(not_words.is_err(), "a command is words");
}
