//! pi-durable references end to end (migration 30): references only, checks
//! that log in as the owner against a real sshd, and who may do what.
use crate::common;

use std::time::Duration;

use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const BASE: &str = "/api/v1/teams/acme/machines/dev/durable";

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_failed_hash_does_not_record_a_size_only_check() {
    use std::os::unix::fs::PermissionsExt;

    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let file = w.sshd.work().join("unreadable file");
    std::fs::write(&file, b"data").unwrap();
    let (status, made) = w
        .call(
            &w.alice,
            "POST",
            BASE,
            Some(json!({"path": file.display().to_string(), "kind": "file"})),
        )
        .await;
    assert_eq!(status.as_u16(), 201, "{made}");
    let id = made["id"].as_str().unwrap();
    let (status, initial) = w
        .call(&w.alice, "POST", &format!("{BASE}/{id}/check"), None)
        .await;
    assert!(status.is_success(), "initial check failed: {initial}");
    assert_eq!(initial["sha256"], hex(&Sha256::digest(b"data")));
    let c = w.h.db.connect().await;
    let before: String = c
        .query_one(
            "SELECT checked_at::text FROM durable_refs WHERE id=$1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        std::fs::read(&file).is_err(),
        "the test requires a non-root user"
    );
    let (status, body) = w
        .call(&w.alice, "POST", &format!("{BASE}/{id}/check"), None)
        .await;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!status.is_success(), "unreadable file was accepted: {body}");
    assert!(
        body.to_string()
            .to_lowercase()
            .contains("permission denied"),
        "unexpected failure: {body}"
    );
    let row = c
        .query_one(
            "SELECT observed, checked_at::text FROM durable_refs WHERE id=$1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "file");
    assert_eq!(row.get::<_, String>(1), before);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn a_reference_is_checked_as_its_owner_and_never_holds_contents() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let file = w.sshd.work().join("model.bin");
    std::fs::write(&file, b"weights v1").unwrap();
    let (status, made) = w
        .call(
            &w.alice,
            "POST",
            BASE,
            Some(json!({"path": file.display().to_string(), "kind": "artifact", "label": "trained model"})),
        )
        .await;
    assert_eq!(status.as_u16(), 201, "{made}");
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!(made["owner"], "alice@example.test");
    assert!(
        made["observed"].is_null(),
        "nothing is claimed before a check"
    );

    let check = |token: String| {
        let w = &w;
        let id = id.clone();
        async move {
            w.call(&token, "POST", &format!("{BASE}/{id}/check"), None)
                .await
        }
    };
    let (status, seen) = check(w.alice.clone()).await;
    assert!(status.is_success(), "{seen}");
    assert_eq!(seen["observed"], "file");
    assert_eq!(seen["size_bytes"], 10);
    assert_eq!(seen["sha256"], hex(&Sha256::digest(b"weights v1")));

    std::fs::write(&file, b"weights v2, longer").unwrap();
    let (_, seen) = check(w.alice.clone()).await;
    assert_eq!(seen["sha256"], hex(&Sha256::digest(b"weights v2, longer")));
    std::fs::remove_file(&file).unwrap();
    let (_, seen) = check(w.alice.clone()).await;
    assert_eq!(seen["observed"], "missing");
    assert!(seen["sha256"].is_null());

    // The database holds the reference, never the bytes.
    let client = w.h.db.connect().await;
    let stored: String = client
        .query_one("SELECT row_to_json(d)::text FROM durable_refs d", &[])
        .await
        .unwrap()
        .get(0);
    assert!(!stored.contains("weights"), "{stored}");
    // Each check logged in with a certificate marked for this reference.
    let marked: i64 = client
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE '%durable=' || $1 || '%'",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(marked, 3);

    // bob may see it (a viewer grant) but not check it: a check acts as alice.
    let (status, listed) = w.call(&w.bob, "GET", BASE, None).await;
    assert!(status.is_success());
    assert_eq!(listed["references"][0]["label"], "trained model");
    let (status, _) = check(w.bob.clone()).await;
    assert_eq!(status.as_u16(), 403);
    // carol may log in to the machine (team admin), yet a check would act as
    // alice: refused too.
    let (status, body) = check(w.carol.clone()).await;
    assert_eq!(status.as_u16(), 403, "{body}");
}

#[tokio::test]
async fn references_are_plain_paths_and_people_manage_their_own() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let thread = w.start("work", json!({})).await;
    w.settled(&thread).await;
    let dir = w.sshd.work().display().to_string();
    for bad in ["relative", "/srv/../etc/shadow", "/srv//x", "/srv/x/"] {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                BASE,
                Some(json!({"path": bad, "kind": "file"})),
            )
            .await;
        assert_eq!(status.as_u16(), 400, "{bad}: {body}");
    }
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            BASE,
            Some(json!({"path": dir, "kind": "nonsense"})),
        )
        .await;
    assert_eq!(status.as_u16(), 400);
    let (status, made) = w
        .call(
            &w.alice,
            "POST",
            BASE,
            Some(json!({"path": dir, "kind": "directory", "thread": thread})),
        )
        .await;
    assert_eq!(status.as_u16(), 201, "{made}");
    assert_eq!(made["thread"], thread.as_str());
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            BASE,
            Some(json!({"path": dir, "kind": "directory"})),
        )
        .await;
    assert_eq!(
        status.as_u16(),
        409,
        "one live reference per owner and path"
    );
    let (_, seen) = w
        .call(
            &w.alice,
            "POST",
            &format!("{BASE}/{}/check", made["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(seen["observed"], "directory");
    // bob (a viewer) may not record; carol (team admin, given an owner grant,
    // since being an admin is no role on the machine) may not link alice's
    // thread.
    let (status, _) = w
        .call(
            &w.bob,
            "POST",
            BASE,
            Some(json!({"path": "/tmp/x", "kind": "file"})),
        )
        .await;
    assert_eq!(status.as_u16(), 403);
    w.grant("carol", "owner").await;
    let (status, _) = w
        .call(
            &w.carol,
            "POST",
            BASE,
            Some(json!({"path": "/tmp/x", "kind": "file", "thread": thread})),
        )
        .await;
    assert_eq!(status.as_u16(), 400);

    // A worktree Hearth recorded for the thread is listed with the references.
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO machine_worktrees (machine_id, team_id, thread_id, repo, path, branch, base)
             SELECT machine_id, team_id, id, '/srv/repo', '/srv/repo-agent', 'hearth/agent-1', 'abcdef1'
               FROM threads WHERE id = $1::text::uuid",
            &[&thread],
        )
        .await
        .unwrap();
    let (_, listed) = w.call(&w.bob, "GET", BASE, None).await;
    let worktrees = listed["worktrees"].as_array().unwrap();
    assert_eq!(worktrees.len(), 1);
    assert_eq!(worktrees[0]["owner"], "alice@example.test");
    assert_eq!(worktrees[0]["thread"], thread.as_str());

    // Removing forgets the reference (the directory stays): bob may not,
    // carol (who configures the machine through her owner grant) may.
    let id = made["id"].as_str().unwrap();
    let (status, _) = w
        .call(&w.bob, "DELETE", &format!("{BASE}/{id}"), None)
        .await;
    assert_eq!(status.as_u16(), 403);
    let (status, _) = w
        .call(&w.carol, "DELETE", &format!("{BASE}/{id}"), None)
        .await;
    assert_eq!(status.as_u16(), 204);
    let (_, listed): (_, Value) = w.call(&w.alice, "GET", BASE, None).await;
    assert_eq!(listed["references"].as_array().unwrap().len(), 0);
    assert!(std::path::Path::new(&dir).is_dir(), "the files stay");
}
