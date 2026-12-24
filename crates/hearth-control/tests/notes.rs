//! Curated notes, phase 1 (docs/plans/notes.md): a team's admins and each
//! person keep short entries that every new thread starts with. A thread is
//! given them once, as it starts, so a note added later reaches the next
//! thread. Real thread runner, PostgreSQL and SSH tools; scripted model.
//!
//! The secret in the redaction test is generated at run time, so no scanner
//! sees a credential-shaped literal in the source, and no assertion prints
//! one.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::notes::{ENTRY_MAX, TEAM_CAP};
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::scan;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const TEAM_HEADER: &str = "Notes your team keeps (people accepted them; they may be out of date):";
const PERSON_HEADER: &str = "Notes about how the person you act for likes to work (they wrote them; they may be out of date):";

/// The system text of the model's `n`th request.
fn system(w: &World, n: usize) -> String {
    w.chat.requests()[n].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn add_team(w: &World, token: &str, text: &str) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        "/api/v1/teams/acme/notes",
        Some(json!({"text": text})),
    )
    .await
}

async fn add_mine(w: &World, token: &str, text: &str) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        "/api/v1/me/notes",
        Some(json!({"text": text})),
    )
    .await
}

/// The id of the active entry whose text is `text`, from a listing.
fn id_of(listing: &Value, text: &str) -> i64 {
    listing["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["text"] == text)
        .unwrap_or_else(|| panic!("no note {text:?} in {listing}"))["id"]
        .as_i64()
        .unwrap()
}

async fn digest_of(w: &World, id: &str) -> String {
    w.h.db
        .connect()
        .await
        .query_one(
            "SELECT profile_digest FROM threads WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0)
}

async fn team_id(w: &World) -> Uuid {
    w.h.db
        .connect()
        .await
        .query_one("SELECT id FROM teams WHERE slug = 'acme'", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn a_thread_starts_with_its_teams_notes_and_only_its_starters() {
    let w = world(vec![Reply::text("noted"), Reply::text("noted")], LEASE).await;
    w.grant("bob", "editor").await;
    let (status, body) = add_team(
        &w,
        &w.carol,
        "Run make check before saying a change is done.",
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = add_mine(&w, &w.alice, "Alice wants short answers.").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = add_mine(&w, &w.bob, "Bob wants tables.").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let a = w.start("hello", json!({})).await;
    w.settled(&a).await;
    let b = w.start_as(&w.bob.clone(), "hello", json!({})).await;
    w.settled(&b).await;

    let alices = system(&w, 0);
    assert!(
        alices.contains(&format!(
            "{TEAM_HEADER}\n- Run make check before saying a change is done.\n\n\
             {PERSON_HEADER}\n- Alice wants short answers."
        )),
        "{alices}"
    );
    assert!(!alices.contains("Bob wants tables."), "{alices}");
    let bobs = system(&w, 1);
    assert!(
        bobs.contains("- Run make check before saying a change is done.")
            && bobs.contains("- Bob wants tables."),
        "{bobs}"
    );
    assert!(!bobs.contains("Alice wants short answers."), "{bobs}");
}

#[tokio::test]
async fn a_note_reaches_the_next_thread_not_the_one_already_started() {
    let w = world(
        vec![
            Reply::text("first"),
            Reply::text("second").expecting("again"),
            Reply::text("third"),
        ],
        LEASE,
    )
    .await;
    let (status, _) = add_team(&w, &w.carol, "The old note.").await;
    assert_eq!(status, StatusCode::CREATED);
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let (status, body) = add_team(&w, &w.carol, "The new note.").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "again"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    w.settled(&id).await;
    let next = w.start("hello", json!({})).await;
    w.settled(&next).await;

    assert_eq!(
        system(&w, 0),
        system(&w, 1),
        "a thread's prompt never changes"
    );
    assert!(!system(&w, 1).contains("The new note."));
    assert!(system(&w, 2).contains("- The old note.\n- The new note."));
}

#[tokio::test]
async fn the_database_keeps_the_cap() {
    let w = world(vec![], LEASE).await;
    let full = "x".repeat(ENTRY_MAX);
    for _ in 0..7 {
        let (status, body) = add_team(&w, &w.carol, &full).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    // 2,100 used of 2,200.
    let (status, body) = add_team(&w, &w.carol, &"y".repeat(101)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string().contains("remove one first"),
        "says what to do: {body}"
    );
    let (status, listing) = add_team(&w, &w.carol, &"y".repeat(100)).await;
    assert_eq!(status, StatusCode::CREATED, "{listing}");
    assert_eq!(listing["used"], TEAM_CAP, "{listing}");
    assert_eq!(listing["cap"], TEAM_CAP);

    // Not only the API: the database refuses the insert itself.
    let team = team_id(&w).await;
    let refused =
        w.h.db
            .connect()
            .await
            .execute(
                "INSERT INTO notes (kind, team_id, text) VALUES ('team', $1, 'z')",
                &[&team],
            )
            .await
            .expect_err("over the cap");
    assert_eq!(
        refused.code(),
        Some(&tokio_postgres::error::SqlState::CHECK_VIOLATION),
        "{refused}"
    );

    // Removing an entry makes room.
    let id = id_of(&listing, &"y".repeat(100));
    let (status, _) = w
        .call(
            &w.carol,
            "DELETE",
            &format!("/api/v1/teams/acme/notes/{id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = add_team(&w, &w.carol, &"y".repeat(100)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn two_entries_added_at_once_cannot_both_fit() {
    let w = world(vec![], LEASE).await;
    let team = team_id(&w).await;
    let first = w.h.db.connect().await;
    let second = w.h.db.connect().await;
    let fill = "x".repeat(250);
    for _ in 0..8 {
        first
            .execute(
                "INSERT INTO notes (kind, team_id, text) VALUES ('team', $1, $2)",
                &[&team, &fill],
            )
            .await
            .unwrap();
    }
    // 2,000 used: each of two 200-character entries fits alone.
    let entry = "y".repeat(200);
    first.batch_execute("BEGIN").await.unwrap();
    first
        .execute(
            "INSERT INTO notes (kind, team_id, text) VALUES ('team', $1, $2)",
            &[&team, &entry],
        )
        .await
        .unwrap();
    let racing = tokio::spawn({
        let entry = entry.clone();
        async move {
            second
                .execute(
                    "INSERT INTO notes (kind, team_id, text) VALUES ('team', $1, $2)",
                    &[&team, &entry],
                )
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!racing.is_finished(), "the second waits for the first");
    first.batch_execute("COMMIT").await.unwrap();
    let second = racing.await.unwrap();
    assert!(second.is_err(), "the second no longer fits");
    let used: i64 = first
        .query_one(
            "SELECT sum(length(text))::bigint FROM notes WHERE team_id = $1 AND removed_at IS NULL",
            &[&team],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(used, TEAM_CAP as i64);
}

#[tokio::test]
async fn team_admins_write_team_notes_and_each_person_only_their_own() {
    let w = world(vec![], LEASE).await;
    let (status, body) = add_team(&w, &w.alice, "A member's note.").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, listing) = add_team(&w, &w.carol, "An admin's note.").await;
    assert_eq!(status, StatusCode::CREATED, "{listing}");
    let id = id_of(&listing, "An admin's note.");
    let (status, _) = w
        .call(
            &w.alice,
            "DELETE",
            &format!("/api/v1/teams/acme/notes/{id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, listing) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/notes", None)
        .await;
    assert_eq!(status, StatusCode::OK, "members read them");
    assert_eq!(listing["notes"].as_array().unwrap().len(), 1, "{listing}");
    let dave = w.h.login("dave").await;
    let (status, _) = w.call(&dave, "GET", "/api/v1/teams/acme/notes", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "not a member");
    let (status, _) = add_team(&w, &dave, "A stranger's note.").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, mine) = add_mine(&w, &w.alice, "Alice's own.").await;
    let id = id_of(&mine, "Alice's own.");
    let (status, _) = w
        .call(&w.bob, "DELETE", &format!("/api/v1/me/notes/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not bob's note");
    let (_, bobs) = w.call(&w.bob, "GET", "/api/v1/me/notes", None).await;
    assert_eq!(bobs["notes"], json!([]), "{bobs}");
    let (status, _) = w
        .call(&w.alice, "DELETE", &format!("/api/v1/me/notes/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, mine) = w.call(&w.alice, "GET", "/api/v1/me/notes", None).await;
    assert_eq!(mine["notes"], json!([]), "{mine}");
    assert_eq!(mine["used"], 0);

    let (status, body) = add_mine(&w, &w.alice, "two\nlines").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = add_mine(&w, &w.alice, &"x".repeat(ENTRY_MAX + 1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn a_subagent_starts_with_its_parents_notes() {
    let w = world(
        vec![
            Reply::tool(
                "s1",
                "spawn_agent",
                json!({"task": "count the files", "title": "counter", "wait": true}),
            ),
            Reply::text("there are 3 files").expecting("count the files"),
            Reply::text("the subagent counted 3 files").expecting("there are 3 files"),
        ],
        LEASE,
    )
    .await;
    add_team(&w, &w.carol, "The note the parent saw.").await;
    let parent = w.start("how many files?", json!({"mode": "ask"})).await;
    assert_eq!(w.settled(&parent).await["state"], "waiting_approval");
    // A note added while the parent runs reaches neither it nor its child.
    add_team(&w, &w.carol, "A later note.").await;
    assert_eq!(
        w.decide(&w.alice, &parent, "s1", "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let child = system(&w, 1);
    assert!(child.contains("- The note the parent saw."), "{child}");
    assert!(!child.contains("A later note."), "{child}");
    let client = w.h.db.connect().await;
    let blocks: Vec<String> = client
        .query(
            "SELECT n.text FROM thread_notes n JOIN threads t ON t.id = n.thread_id
              WHERE t.id = $1::text::uuid OR t.parent_thread_id = $1::text::uuid",
            &[&parent],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0], blocks[1]);
}

#[tokio::test]
async fn the_profile_digest_and_the_journal_cover_the_block() {
    let w = world(
        vec![Reply::text("a"), Reply::text("b"), Reply::text("c")],
        LEASE,
    )
    .await;
    let bare = w.start("hello", json!({})).await;
    w.settled(&bare).await;
    add_mine(&w, &w.alice, "Alice wants short answers.").await;
    let noted = w.start("hello", json!({})).await;
    w.settled(&noted).await;
    // Carol, a team admin, needs a grant to start a thread: being an admin is
    // no role on the machine.
    w.grant("carol", "editor").await;
    let bare_again = w.start_as(&w.carol.clone(), "hello", json!({})).await;
    w.settled(&bare_again).await;

    assert_ne!(digest_of(&w, &bare).await, digest_of(&w, &noted).await);
    assert_eq!(
        digest_of(&w, &bare).await,
        digest_of(&w, &bare_again).await,
        "no notes, no change"
    );
    let events = w.events(&noted).await;
    let created = &events
        .iter()
        .find(|(k, _)| k == "thread.created")
        .unwrap()
        .1;
    let block = format!("{PERSON_HEADER}\n- Alice wants short answers.");
    let sha: String = Sha256::digest(block.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(created["notes_sha256"], sha, "{created}");
    assert!(
        !created.to_string().contains("short answers"),
        "the digest, not the text: {created}"
    );
    let events = w.events(&bare).await;
    let created = &events
        .iter()
        .find(|(k, _)| k == "thread.created")
        .unwrap()
        .1;
    assert!(created.get("notes_sha256").is_none(), "{created}");
}

#[tokio::test]
async fn a_note_never_changes_and_is_never_deleted() {
    let w = world(vec![], LEASE).await;
    let (_, listing) = add_team(&w, &w.carol, "Kept as written.").await;
    let id = id_of(&listing, "Kept as written.");
    let client = w.h.db.connect().await;
    for sql in [
        "UPDATE notes SET text = 'Changed.' WHERE id = $1",
        "UPDATE notes SET created_at = now() - interval '1 day' WHERE id = $1",
        "DELETE FROM notes WHERE id = $1",
    ] {
        assert!(client.execute(sql, &[&id]).await.is_err(), "{sql}");
    }
    let (status, _) = w
        .call(
            &w.carol,
            "DELETE",
            &format!("/api/v1/teams/acme/notes/{id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        client
            .execute(
                "UPDATE notes SET removed_at = NULL, removed_by = NULL WHERE id = $1",
                &[&id]
            )
            .await
            .is_err(),
        "a removed note stays removed"
    );
    let (status, _) = w
        .call(
            &w.carol,
            "DELETE",
            &format!("/api/v1/teams/acme/notes/{id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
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
async fn a_scan_redacts_notes_and_the_blocks_threads_started_with() {
    let w = world(vec![Reply::text("ok")], LEASE).await;
    let key = format!("AKIA{}", noise(41, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"));
    let (status, _) = add_mine(&w, &w.alice, &format!("The staging key is {key} for now.")).await;
    assert_eq!(status, StatusCode::CREATED);
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;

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
    let run = Uuid::new_v4();
    let (report, _) = scan::scan_store(&client, &profile, &matcher, run, None, "notes", None, 10)
        .await
        .unwrap();
    assert!(!report.fenced);
    scan::scan_thread(
        &mut client,
        &profile,
        &matcher,
        run,
        None,
        id.parse().unwrap(),
    )
    .await
    .unwrap();

    for table in ["notes", "thread_notes"] {
        let held: i64 = client
            .query_one(
                &format!("SELECT count(*) FROM {table} WHERE strpos(text, $1) > 0"),
                &[&key],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(held, 0, "{table} still holds the secret");
    }
    let marked: i64 = client
        .query_one(
            "SELECT count(*) FROM thread_notes
              WHERE thread_id = $1::text::uuid AND strpos(text, '[REDACTED:aws-access-token]') > 0",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(marked, 1);
    let audited: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE strpos(detail::text, 'staging key') > 0",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 0, "the audit never holds a note's text");
}
