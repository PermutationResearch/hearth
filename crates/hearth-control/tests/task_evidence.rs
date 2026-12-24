//! Task evidence is independently source-authorized and only explicit receipts verify claims.
use crate::common;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn private_evidence_is_not_exposed_to_a_task_viewer_and_reads_are_inert() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let base = "/api/v1/teams/acme/machines/dev/tasks";
    let (status, task) = w
        .call(&w.alice, "POST", base, Some(json!({"title":"Review"})))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{task}");
    let task_id = task["id"].as_i64().unwrap();
    let url = format!("{base}/{task_id}");
    let (_, empty) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(empty["evidence"], json!([]));
    let (_, notes) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/notes",
            Some(json!({"text":"Private claim"})),
        )
        .await;
    let note = notes["notes"][0]["id"].as_i64().unwrap();
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"note","note_id":note})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, own) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(own["evidence"][0]["status"], "asserted");
    assert_eq!(own["evidence"][0]["excerpt"], "Private claim");
    let (_, other) = w.call(&w.bob, "GET", &url, None).await;
    assert_eq!(
        other["evidence"],
        json!([]),
        "a viewer must not receive a private note"
    );
    assert!(!other.to_string().contains("Private claim"));
    w.grant("bob", "editor").await;
    let (denied, _) = w
        .call(
            &w.bob,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"note","note_id":note})),
        )
        .await;
    assert_eq!(
        denied,
        StatusCode::NOT_FOUND,
        "task editing does not grant access to another person's note"
    );
    let client = w.h.db.connect().await;
    if std::env::var("HEARTH_TEST_DATABASE_ROLE").as_deref() == Ok("hearth_app") {
        let may_insert: bool = client
            .query_one(
                "SELECT has_table_privilege('hearth_app','task_evidence_receipts','INSERT')",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert!(
            !may_insert,
            "the serving role cannot create verification receipts"
        );
    }
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM task_events WHERE task_id=$1",
            &[&task_id],
        )
        .await
        .unwrap()
        .get(0);
    let snapshot_sql = "SELECT row_to_json(t)::text,row_to_json(n)::text,(SELECT count(*) FROM thread_events),(SELECT count(*) FROM thread_memory_nodes),(SELECT count(*) FROM task_evidence_links),(SELECT count(*) FROM task_evidence_receipts) FROM machine_tasks t, notes n WHERE t.id=$1 AND n.id=$2";
    let before = client
        .query_one(snapshot_sql, &[&task_id, &note])
        .await
        .unwrap();
    w.call(&w.alice, "GET", &url, None).await;
    let saved = client
        .query_one(snapshot_sql, &[&task_id, &note])
        .await
        .unwrap();
    assert_eq!(
        (
            before.get::<_, String>(0),
            before.get::<_, String>(1),
            before.get::<_, i64>(2),
            before.get::<_, i64>(3),
            before.get::<_, i64>(4),
            before.get::<_, i64>(5)
        ),
        (
            saved.get::<_, String>(0),
            saved.get::<_, String>(1),
            saved.get::<_, i64>(2),
            saved.get::<_, i64>(3),
            saved.get::<_, i64>(4),
            saved.get::<_, i64>(5)
        ),
        "reading leaves task, note, journal, memories and evidence records unchanged"
    );
    let after: i64 = client
        .query_one(
            "SELECT count(*) FROM task_events WHERE task_id=$1",
            &[&task_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, after, "reading the panel does not append history");
}

#[tokio::test]
async fn a_separate_receipt_verifies_the_exact_linked_claim() {
    let w = world(vec![Reply::text("Evidence")], Duration::from_secs(30)).await;
    let thread = w.start("record evidence", json!({})).await;
    w.settled(&thread).await;
    let base = "/api/v1/teams/acme/machines/dev/tasks";
    let (_, task) = w
        .call(&w.alice, "POST", base, Some(json!({"title":"Review"})))
        .await;
    let task_id = task["id"].as_i64().unwrap();
    let url = format!("{base}/{task_id}");
    let (_, notes) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/notes",
            Some(json!({"text":"A claim"})),
        )
        .await;
    let note = notes["notes"][0]["id"].as_i64().unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"note","note_id":note})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, before) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(before["evidence"][0]["status"], "asserted");
    let client = w.h.db.connect().await;
    let link: Uuid = client
        .query_one(
            "SELECT id FROM task_evidence_links WHERE task_id=$1",
            &[&task_id],
        )
        .await
        .unwrap()
        .get(0);
    let verifier: Uuid = client
        .query_one("SELECT person_id FROM notes WHERE id=$1", &[&note])
        .await
        .unwrap()
        .get(0);
    let thread_id = Uuid::parse_str(&thread).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"A claim"));
    let payload: serde_json::Value = client
        .query_one(
            "SELECT payload FROM thread_events WHERE thread_id=$1 AND seq=1",
            &[&thread_id],
        )
        .await
        .unwrap()
        .get(0);
    let evidence_digest = format!("{:x}", Sha256::digest(payload.to_string().as_bytes()));
    let other_digest = format!("{:x}", Sha256::digest(b"a different claim"));
    client.execute("INSERT INTO task_evidence_receipts(id,link_id,claim_sha256,verified_by,evidence_thread,evidence_seq,evidence_sha256) VALUES($1,$2,$3,$4,$5,1,$6)", &[&Uuid::new_v4(),&link,&other_digest,&verifier,&thread_id,&evidence_digest]).await.unwrap();
    let (_, wrong_claim) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(
        wrong_claim["evidence"][0]["status"], "asserted",
        "a receipt for another claim does not verify this one"
    );
    client.execute("INSERT INTO task_evidence_receipts(id,link_id,claim_sha256,verified_by,evidence_thread,evidence_seq,evidence_sha256) VALUES($1,$2,$3,$4,$5,1,$6)", &[&Uuid::new_v4(),&link,&digest,&verifier,&thread_id,&evidence_digest]).await.unwrap();
    let (_, after) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(after["evidence"][0]["status"], "verified");
    let (_, other) = w.call(&w.bob, "GET", &url, None).await;
    assert_eq!(other["evidence"], json!([]));
}

#[tokio::test]
async fn evaluated_team_note_is_still_asserted_without_a_claim_receipt() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let base = "/api/v1/teams/acme/machines/dev/tasks";
    let (_, task) = w
        .call(&w.alice, "POST", base, Some(json!({"title":"Check"})))
        .await;
    let url = format!("{base}/{}", task["id"].as_i64().unwrap());
    let client = w.h.db.connect().await;
    let team: Uuid = client
        .query_one("SELECT id FROM teams WHERE slug='acme'", &[])
        .await
        .unwrap()
        .get(0);
    let user: Uuid = client
        .query_one("SELECT id FROM users WHERE email='alice@example.test'", &[])
        .await
        .unwrap()
        .get(0);
    let suite = Uuid::new_v4();
    let run = Uuid::new_v4();
    client.execute("INSERT INTO eval_suites(id,team_id,name,split_salt,created_by) VALUES($1,$2,'evidence-test',decode('00000000000000000000000000000000','hex'),$3)", &[&suite,&team,&user]).await.unwrap();
    client.execute("INSERT INTO eval_runs(id,suite_id,suite_version,case_ids,case_set,baseline,candidate,overrides,model,binding,grader_version,repeats,mode,budget_tokens,estimate_tokens,started_by,state,finished_at) VALUES($1,$2,1,ARRAY[1]::bigint[],'set','baseline','candidate','{}','model','binding',1,1,'hold',100,1,$3,'passed',clock_timestamp())", &[&run,&suite,&user]).await.unwrap();
    let note: i64 = client.query_one("INSERT INTO notes(kind,team_id,text,created_by,evaluated,eval_run) VALUES('team',$1,'Evaluated claim',$2,'verdict',$3) RETURNING id", &[&team,&user,&run]).await.unwrap().get(0);
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"note","note_id":note})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, task) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(
        task["evidence"][0]["status"], "asserted",
        "a passing note evaluation is not a claim receipt"
    );
}

#[tokio::test]
async fn restricted_thread_memory_is_not_returned_to_a_task_viewer() {
    let w = world(
        vec![Reply::text("Secret thread reply")],
        Duration::from_secs(30),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name":"secret","image":"ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let client = w.h.db.connect().await;
    let principal: String = client
        .query_one(
            "SELECT host_machine_name FROM machines WHERE name='secret'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    w.sshd.allow(&principal);
    let (status, thread) = w.call(&w.alice, "POST", "/api/v1/teams/acme/machines/secret/threads", Some(json!({"message":"private", "workdir":w.sshd.work().display().to_string(), "mode":"auto"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    let thread_id = Uuid::parse_str(thread["id"].as_str().unwrap()).unwrap();
    w.settled(&thread_id.to_string()).await;
    client.execute("INSERT INTO thread_memory_nodes(thread_id,level,idx,text,oldest_at,source) VALUES($1,0,1000,'Restricted memory',0,'verbatim')", &[&thread_id]).await.unwrap();
    let source_seq: i64 = client.query_one("SELECT seq FROM thread_events WHERE thread_id=$1 AND kind='user.message' ORDER BY seq LIMIT 1", &[&thread_id]).await.unwrap().get(0);
    let base = "/api/v1/teams/acme/machines/dev/tasks";
    let (_, task) = w
        .call(&w.alice, "POST", base, Some(json!({"title":"Review"})))
        .await;
    let url = format!("{base}/{}", task["id"].as_i64().unwrap());
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"memory","thread_id":thread_id,"level":0,"idx":1000,"source_seq":source_seq})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, own) = w.call(&w.alice, "GET", &url, None).await;
    assert_eq!(own["evidence"][0]["excerpt"], "Restricted memory");
    assert_eq!(own["evidence"][0]["source"]["eventSeq"], source_seq);
    let (_, other) = w.call(&w.bob, "GET", &url, None).await;
    assert_eq!(other["evidence"], json!([]));
    assert!(!other.to_string().contains("Restricted memory"));
    assert!(!other.to_string().contains(&thread_id.to_string()));

    // Bob can read a team note, but not the private evidence behind its receipt.
    let (status, notes) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/notes",
            Some(json!({"text":"Shared claim"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{notes}");
    let note = notes["notes"][0]["id"].as_i64().unwrap();
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{url}/evidence"),
            Some(json!({"kind":"note","note_id":note})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let link: Uuid = client
        .query_one(
            "SELECT id FROM task_evidence_links WHERE note_id=$1",
            &[&note],
        )
        .await
        .unwrap()
        .get(0);
    let verifier: Uuid = client
        .query_one("SELECT id FROM users WHERE email='alice@example.test'", &[])
        .await
        .unwrap()
        .get(0);
    let payload: serde_json::Value = client
        .query_one(
            "SELECT payload FROM thread_events WHERE thread_id=$1 AND seq=1",
            &[&thread_id],
        )
        .await
        .unwrap()
        .get(0);
    let claim_digest = format!("{:x}", Sha256::digest(b"Shared claim"));
    let evidence_digest = format!("{:x}", Sha256::digest(payload.to_string().as_bytes()));
    client.execute("INSERT INTO task_evidence_receipts(id,link_id,claim_sha256,verified_by,evidence_thread,evidence_seq,evidence_sha256) VALUES($1,$2,$3,$4,$5,1,$6)", &[&Uuid::new_v4(),&link,&claim_digest,&verifier,&thread_id,&evidence_digest]).await.unwrap();
    let (_, own) = w.call(&w.alice, "GET", &url, None).await;
    assert!(
        own["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["excerpt"] == "Shared claim" && item["status"] == "verified")
    );
    let (_, other) = w.call(&w.bob, "GET", &url, None).await;
    assert_eq!(
        other["evidence"],
        json!([]),
        "a restricted verification source must not be exposed or mislabeled"
    );
    assert!(!other.to_string().contains(&thread_id.to_string()));
}
