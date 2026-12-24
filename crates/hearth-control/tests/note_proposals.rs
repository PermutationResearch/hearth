//! Curated notes, phase 2 (docs/plans/notes.md): an agent proposes a note
//! with the `note` tool, and a person accepts or declines it. A proposal is
//! never in a prompt; an accepted note reaches the threads started after
//! it. Real thread runner, PostgreSQL and SSH tools; scripted model.
//!
//! The secret in the redaction test is generated at run time, so no scanner
//! sees a credential-shaped literal in the source.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::notes::{ENTRY_MAX, PROPOSALS_PER_THREAD};
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::scan;
use hearth_control::tools::{self, Class, Replay};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const TEAM: &str = "/api/v1/teams/acme/notes";
const MINE: &str = "/api/v1/me/notes";

fn propose(call: &str, args: Value) -> Reply {
    Reply::tool(call, "note", args)
}

/// The system text of the model's `n`th request.
fn system(w: &World, n: usize) -> String {
    w.chat.requests()[n].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn view(w: &World, token: &str, path: &str) -> Value {
    let (status, v) = w.call(token, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

async fn decide(
    w: &World,
    token: &str,
    base: &str,
    id: i64,
    verb: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("{base}/proposals/{id}/{verb}"),
        body,
    )
    .await
}

fn proposals(v: &Value) -> Vec<Value> {
    v["proposals"].as_array().unwrap().clone()
}

fn texts(v: &Value) -> Vec<String> {
    v["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["text"].as_str().unwrap().to_owned())
        .collect()
}

/// Unread notifications of `kind` for the person holding `token`.
async fn inbox(w: &World, token: &str, kind: &str) -> Vec<Value> {
    let v = view(w, token, "/api/v1/me/notifications").await;
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == kind)
        .cloned()
        .collect()
}

async fn add_team(w: &World, text: &str) {
    let (status, body) = w
        .call(&w.carol, "POST", TEAM, Some(json!({"text": text})))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

fn outputs(results: &[Value]) -> Vec<String> {
    results
        .iter()
        .map(|r| r["output"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads() {
    let note = "Run make check before saying a change is done.";
    let w = world(
        vec![
            propose("n1", json!({"op": "add", "kind": "team", "text": note})),
            Reply::text("proposed"),
            Reply::text("second thread"),
            Reply::text("third thread"),
        ],
        LEASE,
    )
    .await;
    let first = w.start("you should run make check", json!({})).await;
    w.settled(&first).await;
    let said = outputs(&w.results(&first).await);
    assert!(
        said[0].starts_with("Proposed note change"),
        "the agent is told: {said:?}"
    );

    // The proposal, its provenance, and who sees it.
    let carols = view(&w, &w.carol, TEAM).await;
    let p = &proposals(&carols)[0];
    assert_eq!(
        (p["op"].as_str(), p["text"].as_str()),
        (Some("add"), Some(note))
    );
    assert_eq!(p["thread"]["id"], first);
    let kind: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT kind FROM thread_events WHERE thread_id = $1::text::uuid AND seq = $2",
                &[&first, &p["seq"].as_i64().unwrap()],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(kind, "assistant.message", "the reply that proposed it");
    assert_eq!(
        proposals(&view(&w, &w.alice, TEAM).await),
        Vec::<Value>::new()
    );
    let told = inbox(&w, &w.carol, "team_note_proposal").await;
    assert_eq!(told.len(), 1, "an admin is told");
    assert_eq!(told[0]["thread"], first);
    assert!(told[0]["body"].as_str().unwrap().contains(note), "{told:?}");
    assert!(
        inbox(&w, &w.alice, "team_note_proposal").await.is_empty(),
        "a member is not"
    );

    // Never in a prompt before a person accepts it.
    let second = w.start("hello", json!({})).await;
    w.settled(&second).await;
    assert!(!system(&w, 2).contains(note), "{}", system(&w, 2));
    let id = p["id"].as_i64().unwrap();
    let (status, _) = decide(&w, &w.alice, TEAM, id, "accept", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a member does not decide");
    let (status, after) = decide(&w, &w.carol, TEAM, id, "accept", None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(texts(&after), [note]);
    assert_eq!(proposals(&after), Vec::<Value>::new());
    let third = w.start("hello", json!({})).await;
    w.settled(&third).await;
    assert!(
        system(&w, 3).contains(&format!("- {note}")),
        "{}",
        system(&w, 3)
    );

    let audited: Vec<Value> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT detail FROM audit_events WHERE action = 'team.notes' AND outcome = 'ok' ORDER BY id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0]["op"], "accept");
    assert_eq!(audited[0]["proposal"], id);
    assert!(!audited[0].to_string().contains("make check"), "no text");
}

#[tokio::test]
async fn a_persons_proposal_is_theirs_to_decide_and_may_be_edited() {
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "add", "kind": "person", "text": "Alice wants short answers."}),
            ),
            Reply::text("ok"),
        ],
        LEASE,
    )
    .await;
    let t = w.start("shorter, please", json!({})).await;
    w.settled(&t).await;
    let mine = view(&w, &w.alice, MINE).await;
    let id = proposals(&mine)[0]["id"].as_i64().unwrap();
    assert_eq!(inbox(&w, &w.alice, "person_note_proposal").await.len(), 1);
    assert!(inbox(&w, &w.carol, "person_note_proposal").await.is_empty());
    assert!(inbox(&w, &w.carol, "team_note_proposal").await.is_empty());
    assert_eq!(
        proposals(&view(&w, &w.carol, TEAM).await),
        Vec::<Value>::new()
    );
    for token in [&w.bob, &w.carol] {
        let (status, _) = decide(&w, token, MINE, id, "accept", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "not theirs");
    }
    let edited = "Alice wants short answers, in English.";
    let (status, after) = decide(
        &w,
        &w.alice,
        MINE,
        id,
        "accept",
        Some(json!({"text": edited})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(texts(&after), [edited]);
    let (status, _) = decide(&w, &w.alice, MINE, id, "decline", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "decided once");
}

#[tokio::test]
async fn replace_and_remove_name_an_entry_by_its_text() {
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "replace", "kind": "team", "entry": "Old way.", "text": "New way."}),
            ),
            propose(
                "n2",
                json!({"op": "remove", "kind": "team", "entry": "Old way."}),
            ),
            propose(
                "n3",
                json!({"op": "remove", "kind": "team", "entry": "Nothing like this."}),
            ),
            propose(
                "n4",
                json!({"op": "replace", "kind": "team", "entry": "Old way."}),
            ),
            Reply::text("done"),
        ],
        LEASE,
    )
    .await;
    add_team(&w, "Old way.").await;
    let t = w.start("we changed how we do it", json!({})).await;
    w.settled(&t).await;
    let said = outputs(&w.results(&t).await);
    assert!(
        said[2].contains("no team note reads exactly that"),
        "{said:?}"
    );
    assert!(said[3].contains("needs the entry's new `text`"), "{said:?}");
    let ps = proposals(&view(&w, &w.carol, TEAM).await);
    assert_eq!(ps.len(), 2, "two made it: {ps:?}");
    assert_eq!(ps[0]["target"]["text"], "Old way.");

    let (status, after) = decide(
        &w,
        &w.carol,
        TEAM,
        ps[0]["id"].as_i64().unwrap(),
        "accept",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(texts(&after), ["New way."], "replaced");
    let stale = ps[1]["id"].as_i64().unwrap();
    let (status, body) = decide(&w, &w.carol, TEAM, stale, "accept", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "its entry is gone: {body}");
    assert_eq!(
        proposals(&view(&w, &w.carol, TEAM).await).len(),
        1,
        "still waiting"
    );
    let (status, _) = decide(&w, &w.carol, TEAM, stale, "decline", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(texts(&view(&w, &w.carol, TEAM).await), ["New way."]);
}

#[tokio::test]
async fn failed_replacement_preserves_the_old_note_and_proposal() {
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "replace", "kind": "team", "entry": "Old way.", "text": "New way."}),
            ),
            Reply::text("done"),
        ],
        LEASE,
    )
    .await;
    add_team(&w, "Old way.").await;
    let thread = w.start("propose a replacement", json!({})).await;
    w.settled(&thread).await;
    let id = proposals(&view(&w, &w.carol, TEAM).await)[0]["id"]
        .as_i64()
        .unwrap();
    let client = w.h.db.connect().await;
    client.batch_execute("CREATE SEQUENCE note_failure_seen; CREATE FUNCTION reject_new_note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.text = 'New way.' THEN PERFORM nextval('note_failure_seen'); RAISE EXCEPTION 'injected note insertion failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_new_note BEFORE INSERT ON notes FOR EACH ROW EXECUTE FUNCTION reject_new_note();").await.unwrap();
    let (status, body) = decide(&w, &w.carol, TEAM, id, "accept", None).await;
    assert!(
        !status.is_success(),
        "injected failure was accepted: {body}"
    );
    assert!(
        client
            .query_one("SELECT is_called FROM note_failure_seen", &[])
            .await
            .unwrap()
            .get::<_, bool>(0),
        "the insert failure was not reached: {body}"
    );
    let listing = view(&w, &w.carol, TEAM).await;
    assert_eq!(texts(&listing), ["Old way."]);
    assert_eq!(proposals(&listing)[0]["id"], id);
}

#[tokio::test]
async fn accepting_past_the_cap_is_refused_and_leaves_the_proposal() {
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "add", "kind": "team", "text": "y".repeat(50)}),
            ),
            Reply::text("ok"),
        ],
        LEASE,
    )
    .await;
    for i in 0..7 {
        add_team(&w, &format!("{i}{}", "x".repeat(ENTRY_MAX - 1))).await;
    }
    add_team(&w, &"z".repeat(100)).await;
    let t = w.start("remember this", json!({})).await;
    w.settled(&t).await;
    let id = proposals(&view(&w, &w.carol, TEAM).await)[0]["id"]
        .as_i64()
        .unwrap();
    let (status, body) = decide(&w, &w.carol, TEAM, id, "accept", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("remove one first"), "{body}");
    let listing = view(&w, &w.carol, TEAM).await;
    assert_eq!(proposals(&listing).len(), 1, "still waiting");
    let old = listing["notes"][7]["id"].as_i64().unwrap();
    let (status, _) = w
        .call(&w.carol, "DELETE", &format!("{TEAM}/{old}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = decide(&w, &w.carol, TEAM, id, "accept", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_proposal_is_decided_once_and_never_changes() {
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "add", "kind": "team", "text": "Use the staging cluster."}),
            ),
            Reply::text("ok"),
        ],
        LEASE,
    )
    .await;
    let t = w.start("remember this", json!({})).await;
    w.settled(&t).await;
    let id = proposals(&view(&w, &w.carol, TEAM).await)[0]["id"]
        .as_i64()
        .unwrap();
    let (status, _) = decide(
        &w,
        &w.carol,
        TEAM,
        id,
        "decline",
        Some(json!({"text": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a decline takes no text");
    let (status, _) = decide(&w, &w.carol, TEAM, id, "approve", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, after) = decide(&w, &w.carol, TEAM, id, "decline", None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(
        texts(&after),
        Vec::<String>::new(),
        "declined: nothing added"
    );
    let (status, _) = decide(&w, &w.carol, TEAM, id, "accept", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let client = w.h.db.connect().await;
    for sql in [
        "UPDATE note_proposals SET state = 'proposed', decided_at = NULL, decided_by = NULL WHERE id = $1",
        "UPDATE note_proposals SET state = 'accepted' WHERE id = $1",
        "UPDATE note_proposals SET text = 'Something else.' WHERE id = $1",
        "DELETE FROM note_proposals WHERE id = $1",
    ] {
        assert!(client.execute(sql, &[&id]).await.is_err(), "{sql}");
    }
}

#[tokio::test]
async fn a_thread_proposes_a_bounded_number_of_notes() {
    let mut script: Vec<Reply> = (0..=PROPOSALS_PER_THREAD)
        .map(|i| {
            propose(
                &format!("n{i}"),
                json!({"op": "add", "kind": "team", "text": format!("Fact number {i}.")}),
            )
        })
        .collect();
    script.push(Reply::text("done"));
    let w = world(script, LEASE).await;
    let t = w.start("remember everything", json!({})).await;
    w.settled(&t).await;
    let said = outputs(&w.results(&t).await);
    assert!(
        said[PROPOSALS_PER_THREAD as usize].contains("a person decides those first"),
        "{said:?}"
    );
    assert_eq!(
        proposals(&view(&w, &w.carol, TEAM).await).len(),
        PROPOSALS_PER_THREAD as usize
    );
    assert_eq!(
        inbox(&w, &w.carol, "team_note_proposal").await.len(),
        1,
        "one unread notification per thread, refreshed"
    );
}

#[test]
fn the_note_tool_proposes_inside_hearth_and_is_never_run_twice() {
    let spec = tools::builtin()
        .into_iter()
        .find(|s| s.name == "note")
        .expect("the note tool is offered");
    assert_eq!(spec.class, Class::Inside);
    assert!(!spec.machine, "it does not touch the machine");
    assert!(
        !spec.changes,
        "a proposal changes nothing until a person accepts it"
    );
    assert_eq!(spec.replay, Replay::Never, "it writes a proposal");
}

/// `len` characters of `alphabet`, pseudo-random but the same every run.
fn noise(seed: u64, len: usize, alphabet: &str) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            chars[((state >> 33) as usize) % chars.len()]
        })
        .collect()
}

#[tokio::test]
async fn a_scan_redacts_a_proposal_and_its_notification() {
    let key = format!("AKIA{}", noise(43, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"));
    let w = world(
        vec![
            propose(
                "n1",
                json!({"op": "add", "kind": "person", "text": format!("The staging key is {key} for now.")}),
            ),
            Reply::text("ok"),
        ],
        LEASE,
    )
    .await;
    let t = w.start("remember the key", json!({})).await;
    w.settled(&t).await;

    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut client, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let (profile, matcher) = profiles::load(&client, draft.id).await.unwrap();
    scan::scan_thread(
        &mut client,
        &profile,
        &matcher,
        Uuid::new_v4(),
        None,
        t.parse().unwrap(),
    )
    .await
    .unwrap();
    for (table, column) in [("note_proposals", "text"), ("notifications", "body")] {
        let held: i64 = client
            .query_one(
                &format!("SELECT count(*) FROM {table} WHERE strpos({column}, $1) > 0"),
                &[&key],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(held, 0, "{table} still holds the secret");
    }
    let marked: i64 = client
        .query_one(
            "SELECT count(*) FROM note_proposals
              WHERE thread_id = $1::text::uuid AND strpos(text, '[REDACTED:aws-access-token]') > 0",
            &[&t],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(marked, 1);
}
