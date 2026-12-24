//! What a thread changed, and the worktrees its subagents work in
//! (Threads plan piece 7, T-D14): snapshots in the journal at the end of a
//! run and on an editor's request, and worktrees listed and removed. The
//! "machine" is a local sshd; git is the real one.

use crate::common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repository with one commit, inside the "machine".
fn repo(w: &World) -> std::path::PathBuf {
    let repo = w.sshd.work().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    repo
}

async fn snapshots(w: &World, thread: &str) -> Vec<(i64, String, Value)> {
    let client = w.h.db.connect().await;
    client
        .query(
            "SELECT seq, actor_kind, payload FROM thread_events
              WHERE thread_id = $1::text::uuid AND kind = 'changes.snapshot' ORDER BY seq",
            &[&thread],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn worktree_counts_report_truncation_and_handle_older_snapshots() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let thread = uuid::Uuid::parse_str(&id).unwrap();
    let mut c = w.h.db.connect().await;
    let row = c
        .query_one(
            "SELECT machine_id, team_id FROM threads WHERE id=$1",
            &[&thread],
        )
        .await
        .unwrap();
    let machine: uuid::Uuid = row.get(0);
    let team: uuid::Uuid = row.get(1);
    c.execute("INSERT INTO machine_worktrees(machine_id,team_id,thread_id,repo,path,branch,base) VALUES($1,$2,$3,'/repo','/repo/tree','hearth/agent-test','abcdef0')", &[&machine,&team,&thread]).await.unwrap();
    let status = vec![" M file"; 500];
    let commits = vec![json!({"sha":"abc", "subject":"commit"}); 50];
    for (flags, expected) in [(Some(false), false), (Some(true), true), (None, true)] {
        let mut source = json!({"repo": true, "status": status, "commits": commits});
        if let Some(flag) = flags {
            source["status_truncated"] = json!(flag);
            source["commits_truncated"] = json!(flag);
        }
        let tx = c.transaction().await.unwrap();
        tx.query_one("SELECT id FROM threads WHERE id=$1 FOR UPDATE", &[&thread])
            .await
            .unwrap();
        let machine_seq: i64 = tx.query_one("INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1) ON CONFLICT(machine_id) DO UPDATE SET seq=machine_event_counters.seq+1 RETURNING seq", &[&machine]).await.unwrap().get(0);
        tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','changes.snapshot',$4)", &[&thread,&machine,&machine_seq,&source]).await.unwrap();
        tx.commit().await.unwrap();
        let (http, trees) = w
            .call(
                &w.alice,
                "GET",
                "/api/v1/teams/acme/machines/dev/worktrees",
                None,
            )
            .await;
        assert_eq!(http, StatusCode::OK, "{trees}");
        assert_eq!(trees[0]["uncommitted"], 500);
        assert_eq!(trees[0]["commits"], 50);
        assert_eq!(trees[0]["status_truncated"], expected, "{trees}");
        assert_eq!(trees[0]["commits_truncated"], expected, "{trees}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn snapshot_reports_real_git_boundaries() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let repo = repo(&w);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    for i in 0..50 {
        git(
            &repo,
            &[
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                &format!("change {i}"),
            ],
        );
    }
    for i in 0..500 {
        std::fs::write(repo.join(format!("untracked-{i:03}")), b"x").unwrap();
    }
    let id = w
        .start("hello", json!({"workdir": repo.display().to_string()}))
        .await;
    w.settled(&id).await;
    let thread = uuid::Uuid::parse_str(&id).unwrap();
    let c = w.h.db.connect().await;
    let path = repo.display().to_string();
    c.execute("INSERT INTO machine_worktrees(machine_id,team_id,thread_id,repo,path,branch,base) SELECT machine_id,team_id,id,$2,$2,'hearth/agent-boundary',$3 FROM threads WHERE id=$1", &[&thread, &path, &base]).await.unwrap();
    let route = format!("/api/v1/threads/{id}/changes");
    let (status, first) = w.call(&w.alice, "POST", &route, None).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let snapshot = &first["payload"];
    assert_eq!(snapshot["commits"].as_array().unwrap().len(), 50);
    assert_eq!(snapshot["status"].as_array().unwrap().len(), 500);
    assert_eq!(snapshot["commits_truncated"], false);
    assert_eq!(snapshot["status_truncated"], false);
    git(&repo, &["commit", "--allow-empty", "-q", "-m", "one more"]);
    std::fs::write(repo.join("untracked-500"), b"x").unwrap();
    let (status, second) = w.call(&w.alice, "POST", &route, None).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let snapshot = &second["payload"];
    assert_eq!(snapshot["commits"].as_array().unwrap().len(), 50);
    assert_eq!(snapshot["status"].as_array().unwrap().len(), 500);
    assert_eq!(snapshot["commits_truncated"], true);
    assert_eq!(snapshot["status_truncated"], true);
}

#[tokio::test]
async fn a_run_records_what_it_changed() {
    let w = world(
        vec![
            Reply::tool(
                "b1",
                "bash",
                json!({"command": "printf 'x\\n' >> README.md && echo new > new.txt"}),
            ),
            Reply::text("changed two files"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = repo(&w);
    let id = w
        .start(
            "change things",
            json!({"workdir": repo.display().to_string()}),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let shots = snapshots(&w, &id).await;
    assert_eq!(shots.len(), 1, "one snapshot for the run");
    let (seq, actor, s) = &shots[0];
    assert_eq!(
        actor, "system",
        "taken by the platform, as the thread's starter"
    );
    assert_eq!(s["repo"], true);
    assert_eq!(s["branch"], "main");
    assert_eq!(s["head"], git(&repo, &["rev-parse", "HEAD"]));
    assert!(s["base"].is_null(), "no upstream and not a worktree: {s}");
    assert_eq!(strings(&s["status"]), [" M README.md", "?? new.txt"]);
    assert!(s["diff"].as_str().unwrap().contains("+x"), "{s}");
    assert_eq!(s["truncated"], false);
    let kinds = w.kinds(&id).await;
    let completed = kinds.iter().position(|k| k == "turn.completed").unwrap() as i64 + 1;
    assert!(
        *seq < completed,
        "the snapshot is part of the turn: {kinds:?}"
    );
}

#[tokio::test]
async fn automatic_snapshots_do_not_execute_repository_programs() {
    use std::os::unix::fs::PermissionsExt;

    let w = world(
        vec![
            Reply::tool("read", "read_file", json!({"path":"README.md"})),
            Reply::text("read the file"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = repo(&w);
    let marker = w.sshd.work().join("snapshot-program-ran");
    let hook = w.sshd.work().join("snapshot-program");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\nprintf ran >> {}\ncat\n",
            hearth_control::sshexec::quote(marker.to_str().unwrap())
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = hook.to_str().unwrap();
    for setting in [
        "core.fsmonitor",
        "filter.fixture.clean",
        "diff.fixture.textconv",
    ] {
        git(&repo, &["config", setting, command]);
    }
    std::fs::write(
        repo.join(".gitattributes"),
        "README.md filter=fixture diff=fixture\n",
    )
    .unwrap();
    std::fs::write(repo.join("README.md"), "hello\nlater\n").unwrap();
    let id = w
        .start(
            "read the file",
            json!({"mode":"ask","workdir":repo.display().to_string()}),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        !marker.exists(),
        "read-only snapshots must not execute project programs"
    );
    let shots = snapshots(&w, &id).await;
    assert!(
        shots[0].2["diff"].as_str().unwrap().contains("+later"),
        "{shots:?}"
    );
}

#[tokio::test]
async fn no_machine_no_snapshot_and_outside_a_repository_it_says_so() {
    let w = world(
        vec![
            Reply::text("just talking"),
            Reply::tool("b1", "bash", json!({"command": "true"})),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let talk = w.start("hello", json!({})).await;
    w.settled(&talk).await;
    assert!(
        snapshots(&w, &talk).await.is_empty(),
        "a run that never used the machine wakes nothing"
    );
    let elsewhere = w.start("run something", json!({})).await;
    w.settled(&elsewhere).await;
    let shots = snapshots(&w, &elsewhere).await;
    assert_eq!(shots.len(), 1);
    assert_eq!(shots[0].2, json!({"repo": false}));
}

#[tokio::test]
async fn an_editor_refreshes_the_changes_and_a_viewer_cannot() {
    let w = world(
        vec![
            Reply::tool(
                "b1",
                "bash",
                json!({"command": "printf 'x\\n' >> README.md"}),
            ),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = repo(&w);
    let id = w
        .start("change it", json!({"workdir": repo.display().to_string()}))
        .await;
    w.settled(&id).await;
    // Someone changes the checkout after the run.
    std::fs::write(repo.join("README.md"), "hello\nx\nlater\n").unwrap();
    let path = format!("/api/v1/threads/{id}/changes");
    let (status, refused) = w.call(&w.bob, "POST", &path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("thread.changes"),
        "{refused}"
    );
    let (status, event) = w.call(&w.alice, "POST", &path, None).await;
    assert_eq!(status, StatusCode::CREATED, "{event}");
    assert_eq!(event["kind"], "changes.snapshot");
    assert_eq!(event["actor_kind"], "user");
    assert!(
        event["payload"]["diff"]
            .as_str()
            .unwrap()
            .contains("+later"),
        "{event}"
    );
    assert_eq!(snapshots(&w, &id).await.len(), 2);
    let client = w.h.db.connect().await;
    let count = |outcome: &'static str, action: &'static str| {
        let client = &client;
        async move {
            client
                .query_one(
                    "SELECT count(*) FROM audit_events WHERE action = $1 AND outcome = $2",
                    &[&action, &outcome],
                )
                .await
                .unwrap()
                .get::<_, i64>(0)
        }
    };
    assert_eq!(count("ok", "thread.changes").await, 1);
    // The viewer was refused at the door, before anything reached the machine.
    assert_eq!(count("denied", "thread.changes").await, 1);
    assert_eq!(count("denied", "machine.ssh").await, 0);
}

#[tokio::test]
async fn a_subagents_worktree_shows_its_branch_and_is_removed_with_care() {
    let w = world(
        vec![
            Reply::tool(
                "p1",
                "spawn_agent",
                json!({"task": "change it on a branch", "title": "brancher", "worktree": true, "wait": true}),
            ),
            Reply::tool(
                "c1",
                "bash",
                json!({"command": "printf 'y\\n' >> README.md && git -c user.name=t -c user.email=t@example.test commit -qam 'add y' && printf 'z\\n' >> README.md"}),
            )
            .expecting("change it on a branch"),
            Reply::text("committed y, left z"),
            Reply::text("the brancher committed y").expecting("committed y"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = repo(&w);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let parent = w
        .start("delegate", json!({"workdir": repo.display().to_string()}))
        .await;
    assert_eq!(w.settled(&parent).await["state"], "idle");

    let (status, trees) = w
        .call(
            &w.bob,
            "GET",
            "/api/v1/teams/acme/machines/dev/worktrees",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "viewers see the worktrees: {trees}");
    let tree = trees[0].clone();
    assert_eq!(trees.as_array().unwrap().len(), 1);
    assert_eq!(tree["thread_title"], "brancher");
    assert_eq!(tree["repo"], repo.display().to_string());
    assert_eq!(tree["base"], base);
    assert_eq!(tree["uncommitted"], 1);
    assert_eq!(tree["commits"], 1);
    let branch = tree["branch"].as_str().unwrap().to_owned();
    let child = tree["thread"].as_str().unwrap().to_owned();

    // The child's snapshot: its branch, the commit since the base, and the
    // diff from the base (committed and not).
    let s = snapshots(&w, &child).await.pop().unwrap().2;
    assert_eq!(s["branch"], branch);
    assert_eq!(s["base"], base);
    assert_eq!(s["commits"][0]["subject"], "add y");
    assert_eq!(strings(&s["status"]), [" M README.md"]);
    let diff = s["diff"].as_str().unwrap();
    assert!(diff.contains("+y") && diff.contains("+z"), "{diff}");

    let remove = format!(
        "/api/v1/teams/acme/machines/dev/worktrees/{}/remove",
        tree["id"]
    );
    assert_eq!(
        w.call(&w.bob, "POST", &remove, None).await.0,
        StatusCode::FORBIDDEN
    );
    // Not while its thread works.
    let client = w.h.db.connect().await;
    let set_state = |state: &'static str| {
        let client = &client;
        let child = child.clone();
        async move {
            client
                .execute(
                    "UPDATE threads SET state = $2 WHERE id = $1::text::uuid",
                    &[&child, &state],
                )
                .await
                .unwrap();
        }
    };
    set_state("running").await;
    let (status, refused) = w.call(&w.alice, "POST", &remove, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["error"].as_str().unwrap().contains("still working"),
        "{refused}"
    );
    set_state("idle").await;
    // Uncommitted changes need a confirmation.
    let (status, refused) = w.call(&w.alice, "POST", &remove, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("uncommitted changes"),
        "{refused}"
    );
    assert!(
        git(&repo, &["worktree", "list"]).contains(&branch),
        "still there"
    );
    let (status, _) = w
        .call(&w.alice, "POST", &remove, Some(json!({"force": true})))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        !git(&repo, &["worktree", "list"]).contains(&branch),
        "gone from git"
    );
    assert_eq!(
        git(&repo, &["log", "--format=%s", "-n", "1", &branch]),
        "add y",
        "the branch and its commit stay"
    );
    let (_, trees) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/worktrees",
            None,
        )
        .await;
    assert!(trees.as_array().unwrap().is_empty());
    assert_eq!(
        w.call(&w.alice, "POST", &remove, None).await.0,
        StatusCode::NOT_FOUND
    );
    let row = client
        .query_one(
            "SELECT forced, removed_by IS NOT NULL FROM machine_worktrees WHERE thread_id = $1::text::uuid",
            &[&child],
        )
        .await
        .unwrap();
    assert_eq!((row.get::<_, bool>(0), row.get::<_, bool>(1)), (true, true));
    for (sql, why) in [
        (
            "UPDATE machine_worktrees SET path = '/tmp/x'",
            "only gains its removal",
        ),
        (
            "UPDATE machine_worktrees SET forced = false",
            "already removed",
        ),
        ("DELETE FROM machine_worktrees", "append-only"),
    ] {
        let err = client.execute(sql, &[]).await.unwrap_err();
        assert!(format!("{err:?}").contains(why), "{sql}: {err:?}");
    }
}

#[tokio::test]
async fn a_big_diff_is_cut_and_says_so() {
    let w = world(
        vec![
            Reply::tool(
                "b1",
                "bash",
                json!({"command": "yes 'a fairly long line of text' | head -c 300000 >> README.md"}),
            ),
            Reply::text("grew it"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = repo(&w);
    let id = w
        .start("grow it", json!({"workdir": repo.display().to_string()}))
        .await;
    w.settled(&id).await;
    let s = snapshots(&w, &id).await.pop().unwrap().2;
    assert_eq!(s["truncated"], true);
    assert!(s["diff"].as_str().unwrap().len() <= 200_000);
    assert_eq!(strings(&s["status"]), [" M README.md"]);
}
