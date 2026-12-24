//! Historical redaction, slice 1 (docs/plans/historical-redaction.md): a
//! journal link covers the payload's digest (migration 34), so a recorded
//! redaction can replace a payload and both chains still verify; anything
//! else that changes a payload is found. Real PostgreSQL.
use crate::common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::TestDb;
use common::agent::{World, world};
use hearth_control::db::{self, MIGRATIONS};
use hearth_control::integrity;
use hearth_control::redaction::{self, Outcome};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET: &str = "AKIAIOSFODNN7EXAMPLE";

/// A settled thread whose model said a secret; its id and that reply's seq.
async fn said_a_secret() -> (World, Uuid, i64) {
    let w = world(
        vec![Reply::text(format!("the key is {SECRET}, keep it"))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("what is the key?", json!({})).await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let seq: i64 = client
        .query_one(
            "SELECT seq FROM thread_events WHERE thread_id = $1 AND kind = 'assistant.message'",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    (w, thread, seq)
}

/// The reply with its secret replaced, as a scan would make it.
fn scrubbed(payload: &Value) -> Value {
    let mut payload = payload.clone();
    let text = payload["text"]
        .as_str()
        .unwrap()
        .replace(SECRET, "[REDACTED:aws-access-token]");
    payload["text"] = json!(text);
    payload
}

fn findings() -> BTreeMap<String, u64> {
    BTreeMap::from([("aws-access-token".to_owned(), 1)])
}

async fn redact(
    w: &World,
    thread: Uuid,
    seq: i64,
    expected: &[u8; 32],
    payload: &Value,
) -> Outcome {
    let client = w.h.db.connect().await;
    redaction::redact_event(
        &client,
        thread,
        seq,
        expected,
        payload,
        Uuid::new_v4(),
        Uuid::new_v4(),
        &findings(),
    )
    .await
    .unwrap()
}

async fn verify(w: &World) -> integrity::Report {
    let client = w.h.db.connect().await;
    integrity::verify(&client, None).await.unwrap()
}

/// As the table owner, with the journal's guard off: what an attacker with
/// owner rights could do.
async fn as_owner(w: &World, sql: &str) {
    let client = w.h.db.connect().await;
    client
        .batch_execute(&format!(
            "ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only; {sql};
             ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;"
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_recorded_redaction_replaces_the_text_and_the_chains_still_verify() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    let link = |c: &tokio_postgres::Row| c.get::<_, Vec<u8>>(0);
    let before = client
        .query_one(
            "SELECT hash FROM thread_events WHERE thread_id = $1 AND seq = $2",
            &[&thread, &seq],
        )
        .await
        .unwrap();

    assert_eq!(
        redact(&w, thread, seq, &digest, &scrubbed(&payload)).await,
        Outcome::Applied
    );

    let (stored, _) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, scrubbed(&payload));
    assert!(!stored.to_string().contains(SECRET));
    let after = client
        .query_one(
            "SELECT hash FROM thread_events WHERE thread_id = $1 AND seq = $2",
            &[&thread, &seq],
        )
        .await
        .unwrap();
    assert_eq!(
        link(&before),
        link(&after),
        "the link covers the original digest"
    );
    let report = verify(&w).await;
    assert!(report.ok(), "{:?}", report.problems);
    assert_eq!(report.redactions, 1);
    let audited: Value = client
        .query_one(
            "SELECT detail FROM audit_events WHERE action = 'redaction.applied'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited["findings"], json!({"aws-access-token": 1}));
    assert!(
        !audited.to_string().contains(SECRET),
        "only counts and digests are kept"
    );
}

#[tokio::test]
async fn a_payload_redacted_twice_still_verifies() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        redact(&w, thread, seq, &digest, &scrubbed(&payload)).await,
        Outcome::Applied
    );
    let (once, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    let mut twice = once.clone();
    twice["text"] = json!("[REDACTED:everything]");
    assert_eq!(
        redact(&w, thread, seq, &digest, &twice).await,
        Outcome::Applied
    );
    let report = verify(&w).await;
    assert!(report.ok(), "{:?}", report.problems);
    assert_eq!(report.redactions, 2);
}

#[tokio::test]
async fn a_redaction_of_a_payload_that_changed_since_its_scan_is_refused() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, _) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    let wrong = [7u8; 32];
    assert_eq!(
        redact(&w, thread, seq, &wrong, &scrubbed(&payload)).await,
        Outcome::Stale
    );
    let (stored, _) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, payload, "nothing changed");
    assert_eq!(verify(&w).await.redactions, 0);
}

#[tokio::test]
async fn the_same_text_again_records_nothing() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        redact(&w, thread, seq, &digest, &payload).await,
        Outcome::Unchanged
    );
    assert_eq!(verify(&w).await.redactions, 0);
}

#[tokio::test]
async fn a_running_thread_is_not_redacted() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    // Held by another control plane's lease, so this one leaves it alone.
    client
        .execute(
            "UPDATE threads SET state = 'running', lease_owner = 'elsewhere',
                    lease_expires_at = clock_timestamp() + interval '1 hour' WHERE id = $1",
            &[&thread],
        )
        .await
        .unwrap();
    assert_eq!(
        redact(&w, thread, seq, &digest, &scrubbed(&payload)).await,
        Outcome::Busy
    );
    let (stored, _) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored, payload);
    client
        .execute(
            "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL WHERE id = $1",
            &[&thread],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_redaction_keeps_the_payloads_shape() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (_, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    let err = redaction::redact_event(
        &client,
        thread,
        seq,
        &digest,
        &json!("just text"),
        Uuid::new_v4(),
        Uuid::new_v4(),
        &findings(),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("shape"), "{err}");
}

#[tokio::test]
async fn a_redacted_payload_changed_again_by_the_owner_is_found() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let (payload, digest) = redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        redact(&w, thread, seq, &digest, &scrubbed(&payload)).await,
        Outcome::Applied
    );
    as_owner(
        &w,
        &format!(
            "UPDATE thread_events SET payload = jsonb_set(payload, '{{text}}', '\"something else\"')
              WHERE thread_id = '{thread}' AND seq = {seq}"
        ),
    )
    .await;
    let report = verify(&w).await;
    assert!(
        report.problems.contains(&format!(
            "thread {thread}: event {seq} was changed after it was written"
        )),
        "{:?}",
        report.problems
    );
}

#[tokio::test]
async fn a_redaction_record_without_its_audit_row_is_found() {
    let (w, thread, seq) = said_a_secret().await;
    // The owner swaps the text and writes a record to match, but cannot add
    // the audit row without breaking the audit chain.
    as_owner(
        &w,
        &format!(
            "UPDATE thread_events SET payload = jsonb_set(payload, '{{text}}', '\"nothing here\"')
              WHERE thread_id = '{thread}' AND seq = {seq};
             INSERT INTO thread_event_redactions
                 (thread_id, seq, ordinal, profile_id, run_id, from_sha256, to_sha256, findings)
             SELECT thread_id, seq, 1, gen_random_uuid(), gen_random_uuid(), payload_sha256,
                    sha256(convert_to(payload::text, 'UTF8')), '{{}}'
               FROM thread_events WHERE thread_id = '{thread}' AND seq = {seq}"
        ),
    )
    .await;
    let report = verify(&w).await;
    assert!(
        report.problems.contains(&format!(
            "thread {thread}: event {seq} redaction 1 has no audit record"
        )),
        "{:?}",
        report.problems
    );
}

#[tokio::test]
async fn the_guard_lets_a_redaction_change_the_payload_and_nothing_else() {
    let (w, thread, seq) = said_a_secret().await;
    let client = w.h.db.connect().await;
    let err = client
        .batch_execute(&format!(
            "BEGIN; SELECT set_config('hearth.redacting', 'on', true);
             UPDATE thread_events SET kind = 'user.message' WHERE thread_id = '{thread}' AND seq = {seq};
             COMMIT;"
        ))
        .await
        .unwrap_err();
    assert!(
        err.as_db_error().unwrap().message().contains("append-only"),
        "{err}"
    );
    client.batch_execute("ROLLBACK").await.unwrap();
    let err = client
        .batch_execute(&format!(
            "UPDATE thread_events SET payload = '{{}}' WHERE thread_id = '{thread}' AND seq = {seq}"
        ))
        .await
        .unwrap_err();
    assert!(
        err.as_db_error().unwrap().message().contains("append-only"),
        "without the redaction flag no change passes: {err}"
    );
}

/// Schema 33's journal for two threads of three events, written as that
/// version wrote it (links over the payloads).
async fn journal_at_33(client: &tokio_postgres::Client) -> (Uuid, Uuid) {
    let (person, team, host, machine) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
            &[&team, &person],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')", &[&host]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host]).await.unwrap();
    let mut threads = Vec::new();
    let mut machine_seq = 0i64;
    for title in ["one", "two"] {
        let thread = Uuid::new_v4();
        client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,$5,'chat','fixture')", &[&thread, &team, &machine, &person, &title]).await.unwrap();
        for (seq, kind, payload) in [
            (1i64, "user.message", json!({"text": title})),
            (
                2,
                "assistant.message",
                json!({"text": format!("the key is {SECRET}")}),
            ),
            (3, "turn.completed", json!({})),
        ] {
            // The machine's counter steps to this event's number first.
            machine_seq += 1;
            let step = if machine_seq == 1 {
                "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)"
            } else {
                "UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = $1"
            };
            client.execute(step, &[&machine]).await.unwrap();
            let (actor_kind, actor_user) = if seq == 1 {
                ("user", Some(person))
            } else {
                ("system", None)
            };
            client.execute(
                "INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
                &[&thread, &seq, &machine, &machine_seq, &actor_kind, &actor_user, &kind, &payload],
            ).await.unwrap();
        }
        threads.push(thread);
    }
    (threads[0], threads[1])
}

#[tokio::test]
async fn an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify() {
    let db = TestDb::with_migrations(&MIGRATIONS[..33]).await;
    let mut client = db.connect().await;
    let (one, _) = journal_at_33(&client).await;
    // A checkpoint taken before the upgrade fixes the old hashes.
    integrity::checkpoint(&client).await.unwrap();
    let old: Vec<u8> = client
        .query_one(
            "SELECT hash FROM thread_events WHERE thread_id = $1 AND seq = 3",
            &[&one],
        )
        .await
        .unwrap()
        .get(0);

    // 34, then every later migration, in order.
    let later: Vec<i32> = MIGRATIONS[33..].iter().map(|m| m.version).collect();
    assert_eq!(later.first(), Some(&34));
    assert_eq!(db::migrate(&mut client).await.unwrap(), later);

    let report = integrity::verify(&client, None).await.unwrap();
    assert!(report.ok(), "{:?}", report.problems);
    assert_eq!(
        report.checkpoints, 2,
        "the one before and the migration's own"
    );
    let row = client
        .query_one(
            "SELECT v1_hash, hash FROM thread_events WHERE thread_id = $1 AND seq = 3",
            &[&one],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, Vec<u8>>(0), old, "the old hash is kept");
    assert_ne!(
        row.get::<_, Vec<u8>>(1),
        old,
        "the link now covers the digest"
    );
    let rechain: Value = client
        .query_one(
            "SELECT detail FROM audit_events WHERE action = 'integrity.rechain'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        (rechain["threads"].as_i64(), rechain["events"].as_i64()),
        (Some(2), Some(6))
    );

    // An old hash changed afterwards is found, by the old checkpoint and by
    // the re-chain row.
    client
        .batch_execute(&format!(
            "ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only;
             UPDATE thread_events SET v1_hash = sha256('forged') WHERE thread_id = '{one}' AND seq = 3;
             ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;"
        ))
        .await
        .unwrap();
    let report = integrity::verify(&client, None).await.unwrap();
    assert!(
        report.problems.iter().any(|p| p.starts_with(&format!(
            "thread {one}: event 3 differs from audit checkpoint"
        ))),
        "{:?}",
        report.problems
    );
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("kept from before the re-chain")),
        "{:?}",
        report.problems
    );
    drop(client);
    db.drop_db().await;
}
