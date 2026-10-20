//! A05: removing a worktree checks that its thread is idle, then runs git on
//! the machine. A turn that starts in between could make changes that a
//! forced removal then discards. The removal must reserve the thread against
//! new turns until git is done. The "machine" is a local sshd whose git step
//! is held open by a ForceCommand wrapper; git is the real one.
mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
async fn a_turn_cannot_start_while_its_worktree_is_being_removed() {
    let w = world(
        vec![
            Reply::tool(
                "p1",
                "spawn_agent",
                json!({"task": "look around", "title": "brancher", "worktree": true, "wait": true}),
            ),
            Reply::text("looked").expecting("look around"),
            Reply::text("the brancher looked").expecting("looked"),
            // Only a turn that wrongly started during the removal uses this.
            Reply::text("worked in a worktree being removed"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = w.sshd.work().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let parent = w
        .start("delegate", json!({"workdir": repo.display().to_string()}))
        .await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let (_, trees) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/worktrees",
            None,
        )
        .await;
    let tree = trees[0].clone();
    let child = tree["thread"].as_str().unwrap().to_owned();
    let branch = tree["branch"].as_str().unwrap().to_owned();

    // Hold the removal at its git step until the test releases it.
    let held = w.sshd.dir.0.join("removal-held");
    let release = w.sshd.dir.0.join("removal-release");
    let wrapper = w.sshd.dir.0.join("hold-removal.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in *'worktree remove'*)\n  : > '{held}'\n  i=0; while [ ! -e '{release}' ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done;;\nesac\nexec sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
            held = held.display(),
            release = release.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(w.sshd.dir.0.join("sshd_config"))
        .unwrap();
    writeln!(config, "ForceCommand {}", wrapper.display()).unwrap();
    let pid = std::fs::read_to_string(w.sshd.dir.0.join("sshd.pid")).unwrap();
    assert!(
        Command::new("kill")
            .args(["-HUP", pid.trim()])
            .status()
            .unwrap()
            .success()
    );
    tokio::time::sleep(Duration::from_millis(200)).await;

    let router = w.h.router.clone();
    let alice = w.alice.clone();
    let remove = format!(
        "/api/v1/teams/acme/machines/dev/worktrees/{}/remove",
        tree["id"]
    );
    let removing = tokio::spawn(async move {
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(remove)
            .header("authorization", format!("Bearer {alice}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"force": true}).to_string()))
            .unwrap();
        tower::ServiceExt::oneshot(router, request)
            .await
            .unwrap()
            .status()
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !held.exists() {
        assert!(
            Instant::now() < deadline,
            "the removal never reached its git step"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{child}/messages"),
            Some(json!({"text": "change something else"})),
        )
        .await;
    std::fs::write(&release, "").unwrap();
    let removed = removing.await.unwrap();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a turn started while its worktree was being removed: {body}"
    );
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|e| e.contains("being removed")),
        "{body}"
    );
    assert_eq!(removed, StatusCode::NO_CONTENT);
    assert!(!git(&repo, &["worktree", "list"]).contains(&branch));
    assert_eq!(
        w.chat.remaining(),
        1,
        "no model call was made for the refused turn"
    );

    // Done removing: the reservation is gone and the thread takes turns again.
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{child}/messages"),
            Some(json!({"text": "after removal"})),
        )
        .await;
    assert!(
        status != StatusCode::CONFLICT || !body.to_string().contains("being removed"),
        "the reservation outlived the removal: {body}"
    );
}
