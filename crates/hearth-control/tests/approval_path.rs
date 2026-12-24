//! The approval path (docs/verification/approval-path.md): what connects the
//! typed path in `hearth-approval`, which is proved, to the control plane
//! that uses it. The row's trigger and the typed path allow the same steps;
//! `decide` only names a standing policy that really applies; and a journal
//! a real run recorded replays to the same decisions, each one re-derived
//! from what the journal says went in.

use crate::common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{deploy_tool, world};
use hearth_approval::{Ended, Grant, Interrupted, Open, State};
use hearth_control::approval_rules::{self, Decision, Rule};
use hearth_control::tools::{self, Admission, Class, Spec};
use hearth_testmodel::Reply;
use proptest::prelude::*;
use serde_json::{Value, json};

/// The tools the tests' control plane offers: the built-in ones and the
/// harness's outside tool.
fn specs() -> Vec<Spec> {
    let mut specs = tools::builtin();
    specs.push(deploy_tool(Arc::new(AtomicUsize::new(0))).spec);
    specs
}

// ---- the typed path and the row's trigger ------------------------------------

/// The steps `thread_tool_calls_forward` allows, read from the latest
/// migration that defines it.
fn trigger_steps() -> Vec<(String, String)> {
    let migrations = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut defining: Vec<_> = std::fs::read_dir(&migrations)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            std::fs::read_to_string(path)
                .is_ok_and(|sql| sql.contains("FUNCTION thread_tool_calls_forward()"))
        })
        .collect();
    defining.sort();
    let sql =
        std::fs::read_to_string(defining.last().expect("a migration defines the trigger")).unwrap();
    let step = regex::Regex::new(r"OLD\.state = '(\w+)' AND NEW\.state IN \(([^)]*)\)").unwrap();
    step.captures_iter(&sql)
        .flat_map(|found| {
            let from = found[1].to_owned();
            found[2]
                .split(',')
                .map(|to| (from.clone(), to.trim().trim_matches('\'').to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_typed_path_allows_exactly_the_steps_the_rows_trigger_does() {
    let steps = trigger_steps();
    assert!(!steps.is_empty(), "the trigger's steps were not found");
    for (from, to) in &steps {
        for state in [from, to] {
            assert!(
                State::recorded(state).is_some(),
                "the trigger names {state}, which the typed path does not know"
            );
        }
    }
    for from in State::ALL {
        for to in State::ALL {
            let by_trigger = steps
                .iter()
                .any(|(f, t)| f == from.as_str() && t == to.as_str());
            assert_eq!(
                from.may_become(to),
                by_trigger,
                "{} -> {}: the typed path and the trigger disagree",
                from.as_str(),
                to.as_str()
            );
        }
    }
}

/// Every Rust file under `dir`, with its path relative to `root`.
fn sources(root: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(root, &path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path.strip_prefix(root).unwrap().display().to_string();
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// A permit comes from a call's confirmed step, or is a person's own
/// command. The second way has one user: a new one is a new way to run a
/// tool with no call behind it, and belongs in review.
#[test]
fn only_a_persons_own_command_takes_a_permit_without_a_call() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    sources(&src, &src, &mut found);
    let mut users: Vec<&str> = found
        .iter()
        .filter(|(_, text)| text.contains("persons_own("))
        .map(|(name, _)| name.as_str())
        .collect();
    users.sort_unstable();
    assert_eq!(users, ["threads/person_commands.rs"]);
}

// ---- the decision ------------------------------------------------------------

const COMMANDS: [&str; 8] = [
    "ls",
    "cat notes.txt",
    "touch made.txt",
    "rm -rf victim",
    "git push origin main",
    "ls; touch made.txt",
    "echo hi > out.txt",
    "make check && cat build.log",
];

const RULE_WORDS: [&str; 6] = ["rm -rf", "git push", "git", "touch", "ls", "make check"];

/// A call: which tool (an index into [`specs`]) and, for `bash`, which
/// command.
fn arguments(spec: &Spec, command: usize) -> Value {
    if spec.name == "bash" {
        json!({"command": COMMANDS[command % COMMANDS.len()]})
    } else {
        json!({})
    }
}

/// Rules as (decision, the call's own tool or `bash`, a command prefix or
/// the whole tool).
fn rules(spec: &Spec, drawn: &[(u8, bool, Option<usize>)]) -> Vec<Rule> {
    drawn
        .iter()
        .enumerate()
        .map(|(at, (decision, own_tool, words))| {
            let tool = if *own_tool { spec.name } else { "bash" };
            Rule {
                id: at as i64 + 1,
                decision: [Decision::Deny, Decision::Ask, Decision::Allow]
                    [usize::from(*decision) % 3],
                tool: tool.to_owned(),
                command: (*words).filter(|_| tool == "bash").map(|w| {
                    RULE_WORDS[w % RULE_WORDS.len()]
                        .split(' ')
                        .map(str::to_owned)
                        .collect()
                }),
                reason: format!("rule {}", at + 1),
            }
        })
        .collect()
}

fn mode() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("auto"), Just("ask")]
}

fn drawn_rules() -> impl Strategy<Value = Vec<(u8, bool, Option<usize>)>> {
    proptest::collection::vec(
        (0u8..3, any::<bool>(), proptest::option::of(0usize..6)),
        0..5,
    )
}

proptest! {
    /// Whatever the mode and the team's rules, a call that leaves the
    /// machine never runs on a standing policy: a person decides.
    #[test]
    fn an_outside_call_never_runs_without_a_person(
        tool in 0usize..64, command in 0usize..8, mode in mode(), drawn in drawn_rules(),
    ) {
        let specs = specs();
        let spec = &specs[tool % specs.len()];
        let arguments = arguments(spec, command);
        let rules = rules(spec, &drawn);
        if spec.class == Class::Outside {
            prop_assert!(!matches!(
                tools::decide(spec, mode, &arguments, &rules),
                Admission::Run(_)
            ));
        }
    }

    /// When `decide` lets a call run, the policy it names is one that
    /// applies to this call, checked here from the rule and the tool's
    /// declaration, not from `decide`.
    #[test]
    fn a_grant_names_a_policy_that_applies(
        tool in 0usize..64, command in 0usize..8, mode in mode(), drawn in drawn_rules(),
    ) {
        let specs = specs();
        let spec = &specs[tool % specs.len()];
        let arguments = arguments(spec, command);
        let rules = rules(spec, &drawn);
        if let Admission::Run(grant) = tools::decide(spec, mode, &arguments, &rules) {
            prop_assert!(spec.class == Class::Inside);
            for holding in [Decision::Deny, Decision::Ask] {
                prop_assert!(
                    approval_rules::first(&rules, holding, spec.name, &arguments).is_none(),
                    "a {holding:?} rule holds a call that ran"
                );
            }
            let changes = tools::changes(spec, &arguments);
            let task_graph = tools::TASK_GRAPH.contains(&spec.name);
            match grant {
                Grant::AllowRule => {
                    prop_assert!(approval_rules::allows(&rules, spec.name, &arguments));
                }
                Grant::NoChange => prop_assert!(!changes),
                Grant::TaskGraph => prop_assert!(changes && task_graph),
                Grant::Auto => prop_assert!(changes && !task_graph && mode == "auto"),
            }
            if grant != Grant::AllowRule {
                // The rules were not what let it run.
                prop_assert_eq!(
                    tools::decide(spec, mode, &arguments, &[]),
                    Admission::Run(grant)
                );
            }
        }
    }

    /// Deny and ask rules only restrict: with them alone, nothing runs
    /// that would not run with no rules at all.
    #[test]
    fn rules_that_hold_never_let_more_through(
        tool in 0usize..64, command in 0usize..8, mode in mode(), drawn in drawn_rules(),
    ) {
        let specs = specs();
        let spec = &specs[tool % specs.len()];
        let arguments = arguments(spec, command);
        let holding: Vec<Rule> = rules(spec, &drawn)
            .into_iter()
            .filter(|rule| rule.decision != Decision::Allow)
            .collect();
        let with = tools::decide(spec, mode, &arguments, &holding);
        if matches!(with, Admission::Run(_)) {
            prop_assert_eq!(with, tools::decide(spec, mode, &arguments, &[]));
        }
    }

    /// A deny rule for a whole tool refuses every call of it, in every mode
    /// and whatever else the team allows.
    #[test]
    fn a_whole_tool_deny_refuses_every_call(
        tool in 0usize..64, command in 0usize..8, mode in mode(), drawn in drawn_rules(),
    ) {
        let specs = specs();
        let spec = &specs[tool % specs.len()];
        let arguments = arguments(spec, command);
        let mut rules = rules(spec, &drawn);
        rules.push(Rule {
            id: 99,
            decision: Decision::Deny,
            tool: spec.name.to_owned(),
            command: None,
            reason: "never".into(),
        });
        prop_assert!(matches!(
            tools::decide(spec, mode, &arguments, &rules),
            Admission::Refuse(_)
        ));
    }
}

// ---- replay ------------------------------------------------------------------

/// The rule an event names, as the control plane journals it
/// (`Rule::to_json`).
fn rule_of(value: &Value) -> Option<Rule> {
    Some(Rule {
        id: value["id"].as_i64()?,
        decision: Decision::parse(value["decision"].as_str()?)?,
        tool: value["tool"].as_str()?.to_owned(),
        command: value["command"].as_array().map(|words| {
            words
                .iter()
                .filter_map(|word| word.as_str().map(str::to_owned))
                .collect()
        }),
        reason: value["reason"].as_str()?.to_owned(),
    })
}

fn grant_named(name: &str) -> Option<Grant> {
    [
        Grant::Auto,
        Grant::AllowRule,
        Grant::NoChange,
        Grant::TaskGraph,
    ]
    .into_iter()
    .find(|grant| grant.as_str() == name)
}

/// Walk a journal ([`recorded`]) again on the typed path, re-deriving each
/// decision from what the journal says went into it, and return what was
/// decided, in order. A call is what the model's reply proposed: every
/// later event is about that tool and those arguments. An error is an event
/// the path does not offer from where its call stood, an event about a call
/// nobody proposed or a different one, or a decision that does not follow
/// from its inputs.
fn replay(journal: &[(String, Value)], specs: &[Spec]) -> Result<Vec<String>, String> {
    let mut proposed: BTreeMap<&str, (&str, &Value)> = BTreeMap::new();
    let mut rows: BTreeMap<&str, State> = BTreeMap::new();
    let mut decisions = Vec::new();
    for (kind, payload) in journal {
        if kind == "assistant.message" {
            for call in payload["tool_calls"].as_array().into_iter().flatten() {
                let (Some(id), Some(name)) = (call["id"].as_str(), call["name"].as_str()) else {
                    return Err("a proposal without an id or a tool".to_owned());
                };
                if proposed.insert(id, (name, &call["arguments"])).is_some() {
                    return Err(format!("{id}: proposed twice"));
                }
                rows.insert(id, State::Proposed);
                decisions.push(format!("{id}: proposed"));
            }
            continue;
        }
        let Some(call_id) = payload["call_id"].as_str() else {
            continue;
        };
        let Some(&(tool, arguments)) = proposed.get(call_id) else {
            return Err(format!("{call_id}: {kind} for a call nobody proposed"));
        };
        if payload["tool"].as_str().is_some_and(|named| named != tool)
            || (!payload["arguments"].is_null() && payload["arguments"] != *arguments)
        {
            return Err(format!(
                "{call_id}: {kind} is not for the call that was proposed"
            ));
        }
        let spec = || {
            specs
                .iter()
                .find(|spec| spec.name == tool)
                .ok_or_else(|| format!("{call_id}: no tool {tool}"))
        };
        let state = rows[call_id];
        let open = Open::recorded(call_id, state);
        let off_the_path = || format!("{call_id}: {kind} while {}", state.as_str());
        let (next, decided) = match kind.as_str() {
            "tool.pending" => {
                let Some(Open::Proposed(call)) = open else {
                    return Err(off_the_path());
                };
                let rule = rule_of(&payload["rule"]);
                let repeats = payload["repeats_uncertain"] == true;
                let mode = payload["mode"].as_str().unwrap_or_default();
                let agrees = match tools::decide(spec()?, mode, arguments, rule.as_slice()) {
                    Admission::Wait(by) => {
                        !repeats && by.map(|r| r.id) == rule.as_ref().map(|r| r.id)
                    }
                    Admission::Run(_) => repeats && tools::changes(spec()?, arguments),
                    Admission::Refuse(_) => false,
                };
                if !agrees {
                    return Err(format!("{call_id}: held, but its inputs decide otherwise"));
                }
                let why = match rule {
                    Some(rule) => format!("held by rule {}", rule.id),
                    None if repeats => "held: an identical call's outcome is unknown".to_owned(),
                    None => "held for a person".to_owned(),
                };
                (call.hold().to(), why)
            }
            "tool.approved" => {
                let Some(Open::Pending(call)) = open else {
                    return Err(off_the_path());
                };
                (call.approve().to(), "approved by a person".to_owned())
            }
            "tool.answered" => {
                let Some(Open::Pending(call)) = open else {
                    return Err(off_the_path());
                };
                let answered = call
                    .approve()
                    .written(1)
                    .and_then(|approved| approved.start().written(1))
                    .map_err(|_| off_the_path())?;
                (
                    answered.spent().end(Ended::Done).to(),
                    "answered by a person".to_owned(),
                )
            }
            "tool.denied" => match (rule_of(&payload["rule"]), open) {
                (Some(rule), Some(open)) => {
                    let refuses = matches!(
                        tools::decide(spec()?, "auto", arguments, std::slice::from_ref(&rule)),
                        Admission::Refuse(by) if by.id == rule.id
                    );
                    if !refuses {
                        return Err(format!("{call_id}: rule {} does not refuse it", rule.id));
                    }
                    (open.refuse().to(), format!("refused by rule {}", rule.id))
                }
                (None, Some(Open::Pending(call))) => {
                    (call.deny().to(), "denied by a person".to_owned())
                }
                _ => return Err(off_the_path()),
            },
            // The turn ended before the call started. `Threads::finish`
            // cancels it outside the typed path, as the row's trigger allows.
            "tool.cancelled" => match open {
                Some(Open::Proposed(_) | Open::Pending(_) | Open::Approved(_)) => {
                    (State::Cancelled, "cancelled when the turn ended".to_owned())
                }
                _ => return Err(off_the_path()),
            },
            "tool.started" => {
                let by = payload["admitted_by"].as_str().unwrap_or_default();
                let permit = match (open, payload["attempt"].as_i64()) {
                    (Some(Open::Running(call)), Some(attempt)) => {
                        let again = tools::interrupted(
                            payload["replay"].as_str(),
                            Some(spec()?.replay_on_restart()),
                            attempt - 1,
                        );
                        match again {
                            Interrupted::RunAgain(again) if again.number() == attempt => {
                                call.again(again)
                            }
                            _ => {
                                return Err(format!("{call_id}: replay {attempt} is not allowed"));
                            }
                        }
                    }
                    (Some(Open::Approved(call)), None) => {
                        call.start().written(1).map_err(|_| off_the_path())?
                    }
                    (Some(Open::Proposed(call)), None) => {
                        let grant = grant_named(by)
                            .ok_or_else(|| format!("{call_id}: started on {by:?}"))?;
                        let follows = match grant {
                            // The rule that allowed it is not journaled: only
                            // that such a call may be allowed at all.
                            Grant::AllowRule => spec()?.class == Class::Inside,
                            Grant::Auto => {
                                tools::decide(spec()?, "auto", arguments, &[])
                                    == Admission::Run(grant)
                            }
                            Grant::NoChange | Grant::TaskGraph => {
                                tools::decide(spec()?, "ask", arguments, &[])
                                    == Admission::Run(grant)
                            }
                        };
                        if !follows {
                            return Err(format!("{call_id}: {by} does not admit it"));
                        }
                        call.admit(grant).written(1).map_err(|_| off_the_path())?
                    }
                    _ => return Err(off_the_path()),
                };
                if permit.authority().as_str() != by {
                    return Err(format!(
                        "{call_id}: journaled as admitted by {by:?}, but its path gives {}",
                        permit.authority().as_str()
                    ));
                }
                let decided = match payload["attempt"].as_i64() {
                    Some(attempt) => format!("ran again (replay {attempt})"),
                    None => format!("started on {by}"),
                };
                (State::Running, decided)
            }
            "tool.result" if payload["denied"] == true => {
                if state != State::Denied {
                    return Err(off_the_path());
                }
                continue;
            }
            // An answer is its own result, journaled with it.
            "tool.result" if state == State::Done && tool == "ask" => continue,
            "tool.result" => {
                let ended = match payload["state"].as_str() {
                    Some("done") => Ended::Done,
                    Some("failed") => Ended::Failed,
                    Some("cancelled") => Ended::Cancelled,
                    Some("uncertain") => Ended::Uncertain,
                    other => return Err(format!("{call_id}: a result with state {other:?}")),
                };
                match open {
                    Some(Open::Running(call)) => {
                        let step = call.end(ended);
                        (step.to(), format!("ended {}", step.to().as_str()))
                    }
                    Some(Open::Proposed(call)) if ended == Ended::Failed => {
                        (call.fail().to(), "failed before it could run".to_owned())
                    }
                    _ => return Err(off_the_path()),
                }
            }
            _ => continue,
        };
        if !state.may_become(next) && state != next {
            return Err(off_the_path());
        }
        rows.insert(call_id, next);
        decisions.push(format!("{call_id}: {decided}"));
    }
    Ok(decisions)
}

/// What of a journal the replay reads: the calls each model reply proposed
/// and the tool events, and of each the fields a decision goes by. Outputs,
/// hashes and times are left out, so two runs record the same thing.
fn recorded(events: Vec<(String, Value)>) -> Vec<(String, Value)> {
    const KEPT: [&str; 12] = [
        "call_id",
        "tool",
        "arguments",
        "class",
        "mode",
        "rule",
        "repeats_uncertain",
        "replay",
        "admitted_by",
        "attempt",
        "state",
        "denied",
    ];
    events
        .into_iter()
        .filter_map(|(kind, payload)| {
            if kind == "assistant.message" {
                // A proposal's arguments are journaled as the model sent
                // them, as text: read here as the JSON they are.
                let calls: Vec<Value> = payload["tool_calls"]
                    .as_array()?
                    .iter()
                    .map(|call| {
                        let arguments: Value = call["arguments"]
                            .as_str()
                            .and_then(|text| serde_json::from_str(text).ok())
                            .unwrap_or(Value::Null);
                        json!({"id": call["id"], "name": call["name"], "arguments": arguments})
                    })
                    .collect();
                return (!calls.is_empty()).then(|| (kind, json!({"tool_calls": calls})));
            }
            if !kind.starts_with("tool.") {
                return None;
            }
            let kept: serde_json::Map<String, Value> = KEPT
                .iter()
                .filter(|key| !payload[**key].is_null())
                .map(|key| ((*key).to_owned(), payload[*key].clone()))
                .collect();
            Some((kind, Value::Object(kept)))
        })
        .collect()
}

/// The journal `a_real_runs_journal_is_the_recorded_one` records.
const RECORDED: &str = include_str!("fixtures/approval_path_journal.json");

/// What that journal decided, call by call.
const DECISIONS: &str = "\
c1: proposed
c1: started on allow_rule
c1: ended done
c2: proposed
c2: started on no_change
c2: ended done
c3: proposed
c3: refused by rule 1
c4: proposed
c4: held for a person
c4: denied by a person
c5: proposed
c5: held for a person
c5: approved by a person
c5: started on person
c5: ended done
a1: proposed
a1: started on auto
a1: ended done";

#[test]
fn a_recorded_journal_replays_to_the_same_decisions() {
    let journal: Vec<(String, Value)> = serde_json::from_str(RECORDED).unwrap();
    let specs = specs();
    let first = replay(&journal, &specs);
    assert_eq!(
        first,
        replay(&journal, &specs),
        "replaying is deterministic"
    );
    assert_eq!(first.unwrap().join("\n"), DECISIONS);
}

#[test]
fn a_journal_that_starts_a_call_nothing_admitted_does_not_replay() {
    let specs = specs();
    let journal: Vec<(String, Value)> = serde_json::from_str(RECORDED).unwrap();
    // c5 leaves the machine: it started only once a person approved it.
    let without_approval: Vec<_> = journal
        .iter()
        .filter(|(kind, payload)| !(kind == "tool.approved" && payload["call_id"] == "c5"))
        .cloned()
        .collect();
    assert_eq!(
        replay(&without_approval, &specs),
        Err("c5: tool.started while pending_approval".to_owned())
    );
    // The same call journaled as started on a policy: no policy admits it.
    let on_a_policy: Vec<_> = journal
        .iter()
        .filter(|(kind, payload)| {
            !(payload["call_id"] == "c5" && (kind == "tool.pending" || kind == "tool.approved"))
        })
        .map(|(kind, payload)| {
            let mut payload = payload.clone();
            if kind == "tool.started" && payload["call_id"] == "c5" {
                payload["admitted_by"] = json!("auto");
            }
            (kind.clone(), payload)
        })
        .collect();
    assert_eq!(
        replay(&on_a_policy, &specs),
        Err("c5: auto does not admit it".to_owned())
    );
    // A second start of a call that changes something.
    let started_twice: Vec<_> = journal
        .iter()
        .flat_map(|event| {
            let twice = event.0 == "tool.started" && event.1["call_id"] == "a1";
            std::iter::repeat_n(event.clone(), if twice { 2 } else { 1 })
        })
        .collect();
    assert_eq!(
        replay(&started_twice, &specs),
        Err("a1: tool.started while running".to_owned())
    );
    // An approval is for the call that was proposed, not another one.
    let other_arguments: Vec<_> = journal
        .iter()
        .map(|(kind, payload)| {
            let mut payload = payload.clone();
            if kind == "tool.started" && payload["call_id"] == "c5" {
                payload["arguments"] = json!({"env": "staging"});
            }
            (kind.clone(), payload)
        })
        .collect();
    assert_eq!(
        replay(&other_arguments, &specs),
        Err("c5: tool.started is not for the call that was proposed".to_owned())
    );
}

#[test]
fn a_journal_that_cancels_a_running_call_does_not_replay() {
    let specs = specs();
    let journal: Vec<(String, Value)> = serde_json::from_str(RECORDED).unwrap();
    // A turn's end cancels only calls that have not started.
    let cancelled_while_running: Vec<_> = journal
        .iter()
        .flat_map(|(kind, payload)| {
            let mut events = vec![(kind.clone(), payload.clone())];
            if kind == "tool.started" && payload["call_id"] == "c1" {
                events.push((
                    "tool.cancelled".to_owned(),
                    json!({"call_id": "c1", "tool": "bash", "state": "cancelled"}),
                ));
            }
            events
        })
        .collect();
    assert_eq!(
        replay(&cancelled_while_running, &specs),
        Err("c1: tool.cancelled while running".to_owned())
    );
}

/// One thread in `ask` under a deny and an allow rule, one in `auto`: every
/// way a call is decided. What the control plane journals for them is the
/// checked-in recording, and it replays to the same decisions.
#[tokio::test]
async fn a_real_runs_journal_is_the_recorded_one() {
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "touch a.txt"})),
            Reply::tool("c2", "read_file", json!({"path": "notes.txt"})),
            Reply::tool("c3", "bash", json!({"command": "rm -rf victim"})),
            Reply::tool("c4", "bash", json!({"command": "mkdir made"})),
            Reply::tool("c5", "deploy", json!({"env": "prod"})),
            Reply::text("that is all of it"),
            Reply::tool("a1", "bash", json!({"command": "mkdir auto-made"})),
            Reply::text("made"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("notes.txt"), "hello\n").unwrap();
    w.add_rule(
        &w.carol,
        "acme",
        "deny",
        "bash",
        Some("rm -rf"),
        "never delete",
    )
    .await;
    w.add_rule(
        &w.carol,
        "acme",
        "allow",
        "bash",
        Some("touch"),
        "touching is fine",
    )
    .await;

    let asking = w.start("do the work", json!({"mode": "ask"})).await;
    w.settled(&asking).await;
    assert_eq!(
        w.decide(&w.alice, &asking, "c4", "deny").await,
        StatusCode::ACCEPTED
    );
    w.settled(&asking).await;
    assert_eq!(
        w.decide(&w.alice, &asking, "c5", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&asking).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let auto = w.start("and one more", json!({"mode": "auto"})).await;
    let thread = w.settled(&auto).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert!(w.sshd.work().join("a.txt").exists(), "the allowed call ran");
    assert!(
        !w.sshd.work().join("made").exists(),
        "the denied one did not"
    );
    assert!(w.sshd.work().join("auto-made").exists());

    let mut journal = recorded(w.events(&asking).await);
    journal.extend(recorded(w.events(&auto).await));
    let expected: Vec<(String, Value)> = serde_json::from_str(RECORDED).unwrap();
    assert!(
        journal == expected,
        "the control plane journals these calls differently from the recording; it journaled:\n{}",
        serde_json::to_string_pretty(&journal).unwrap()
    );
    let specs = specs();
    let first = replay(&journal, &specs);
    assert_eq!(
        first,
        replay(&journal, &specs),
        "replaying is deterministic"
    );
    assert_eq!(first.unwrap().join("\n"), DECISIONS);
}

/// A cancel at a turn's end journals each call it cancels, the held one and
/// the one behind it, before the turn's own end, and the journal replays.
#[tokio::test]
async fn a_cancelled_turn_journals_each_call_it_never_started() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})).and_tool(
                "d2",
                "read_file",
                json!({"path": "notes.txt"}),
            ),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    w.settled(&id).await;

    let kinds = w.kinds(&id).await;
    assert_eq!(
        &kinds[kinds.len() - 3..],
        ["tool.cancelled", "tool.cancelled", "turn.cancelled"],
        "the cancelled calls are journaled before the turn's end: {kinds:?}"
    );
    let journal = recorded(w.events(&id).await);
    assert_eq!(
        replay(&journal, &specs()).map(|decided| decided.join("\n")),
        Ok("\
d1: proposed
d2: proposed
d1: held for a person
d1: cancelled when the turn ended
d2: cancelled when the turn ended"
            .to_owned())
    );
}
