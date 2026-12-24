//! A person lands a subagent's worktree: its branch merges into the branch its
//! parent was on, after a check they confirmed. The "machine" is a local sshd and
//! git is the real one. Publication's fixed scripts use `flock`, `du -b` and
//! `ulimit -v`, so these run on Linux.
use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::principal::Principal;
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

fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// A parent on `main`, and an idle child with a worktree of its own.
struct Delegated {
    w: World,
    repo: PathBuf,
    tree: PathBuf,
    id: i64,
    child: String,
    parent: String,
}

impl Delegated {
    async fn new() -> Self {
        let w = world(
            vec![
                Reply::tool(
                    "p1",
                    "spawn_agent",
                    json!({"task": "look around", "title": "brancher", "worktree": true, "wait": true}),
                ),
                Reply::text("looked").expecting("look around"),
                Reply::text("the brancher looked").expecting("looked"),
            ],
            Duration::from_secs(30),
        )
        .await;
        let repo = w.sshd.work().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let parent = w
            .start("delegate", json!({"workdir": repo.display().to_string()}))
            .await;
        assert_eq!(w.settled(&parent).await["state"], "idle");
        let found = Self::trees(&w).await;
        let tree = found[0].clone();
        assert_eq!(tree["target_ref"], "refs/heads/main");
        Self {
            repo,
            tree: PathBuf::from(tree["path"].as_str().unwrap()),
            id: tree["id"].as_i64().unwrap(),
            child: tree["thread"].as_str().unwrap().to_owned(),
            parent,
            w,
        }
    }

    async fn trees(w: &World) -> Vec<Value> {
        let (_, trees) = w
            .call(
                &w.alice,
                "GET",
                "/api/v1/teams/acme/machines/dev/worktrees",
                None,
            )
            .await;
        trees.as_array().unwrap().clone()
    }

    fn land_path(&self) -> String {
        format!("/api/v1/teams/acme/machines/dev/worktrees/{}/land", self.id)
    }

    async fn land_as(&self, token: &str, check: &str) -> (StatusCode, Value) {
        self.w
            .call(
                token,
                "POST",
                &self.land_path(),
                Some(json!({"check": check})),
            )
            .await
    }

    async fn land(&self, check: &str) -> (StatusCode, Value) {
        self.land_as(&self.w.alice, check).await
    }

    fn main_head(&self) -> String {
        git(&self.repo, &["rev-parse", "main"])
    }
}

#[tokio::test]
async fn a_person_lands_a_branch_on_the_branch_its_parent_was_on() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let branch_head = git(&d.tree, &["rev-parse", "HEAD"]);
    let before = d.main_head();
    let marker = d.w.sshd.dir.0.join("check-ran-in");

    let (status, body) = d
        .land(&format!(
            "test -f feature.txt && pwd > '{}'",
            marker.display()
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "published");

    // The parent's checkout has the work, and the branch was merged, not rewritten.
    let after = d.main_head();
    assert_ne!(after, before);
    assert_eq!(body["commit"], after.as_str());
    assert_eq!(git(&d.repo, &["rev-parse", "main^1"]), before);
    assert_eq!(git(&d.repo, &["rev-parse", "main^2"]), branch_head);
    assert_eq!(
        std::fs::read_to_string(d.repo.join("feature.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(git(&d.repo, &["status", "--porcelain"]), "");

    // The check ran in an isolated copy, never in the person's checkout.
    let ran_in = std::fs::read_to_string(&marker).unwrap();
    assert!(
        !ran_in.trim().starts_with(&d.repo.display().to_string()),
        "the check ran in the parent's checkout: {ran_in}"
    );

    for thread in [&d.child, &d.parent] {
        let landed: Vec<Value> =
            d.w.events(thread)
                .await
                .into_iter()
                .filter(|(kind, _)| kind == "worktree.landed")
                .map(|(_, payload)| payload)
                .collect();
        assert_eq!(landed.len(), 1, "journal of {thread}");
        assert_eq!(landed[0]["commit"], after.as_str());
        assert_eq!(landed[0]["target_ref"], "refs/heads/main");
    }
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "published"
    );
    assert_eq!(
        d.w.call(&d.w.admin, "GET", "/api/v1/teams/acme/audit", None)
            .await
            .1
            .to_string()
            .matches("worktree.land")
            .count(),
        1,
        "one audit record"
    );

    // Landing again changes nothing, and new work on the branch can still land.
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("already on"),
        "{body}"
    );
    assert_eq!(d.main_head(), after);
    commit(&d.tree, "more.txt", "more\n", "more");
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::OK, "new commits land: {body}");
    assert!(d.repo.join("more.txt").exists());
}

#[tokio::test]
async fn a_failed_check_lands_nothing_and_no_check_is_refused() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let before = d.main_head();
    for empty in ["", "   \n"] {
        let (status, body) = d.land(empty).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let (status, body) = d.land("echo no; exit 3").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("the check failed"),
        "{body}"
    );
    assert_eq!(d.main_head(), before);
    assert!(!d.repo.join("feature.txt").exists());
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "refused"
    );
    // The threads are free again.
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn only_the_person_who_started_the_work_can_land_it() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let before = d.main_head();
    d.w.grant("bob", "editor").await;
    let (status, body) = d.land_as(&d.w.bob, "true").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "another editor: {body}");
    assert!(
        body["error"].as_str().unwrap().contains("who started"),
        "{body}"
    );
    d.w.grant("bob", "viewer").await;
    let (status, _) = d.land_as(&d.w.bob, "true").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a viewer");

    // Nor can Hearth or anything acting without a person's id.
    let refused =
        d.w.h
            .app
            .threads
            .land_worktree(
                &d.w.h.app.control,
                &Principal::System,
                "acme",
                "dev",
                d.id,
                "true",
            )
            .await;
    assert!(refused.is_err(), "the control plane landed work by itself");
    assert_eq!(d.main_head(), before);
}

#[tokio::test]
async fn a_cli_token_cannot_land_work() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let before = d.main_head();
    // Anything holding the person's token, such as an agent on their computer.
    let (status, body, _) =
        d.w.h
            .call_cli(
                "POST",
                &d.land_path(),
                Some(&d.w.alice),
                Some(json!({"check": "true"})),
            )
            .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a CLI token was not refused: {body}"
    );
    assert_eq!(body["code"], "browser_required", "{body}");
    assert_eq!(d.main_head(), before, "a CLI token landed work");
    // The same person in their browser can.
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(d.main_head(), before);
}

#[tokio::test]
async fn uncommitted_or_empty_work_does_not_land() {
    let d = Delegated::new().await;
    let before = d.main_head();
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("no commits"),
        "{body}"
    );

    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    std::fs::write(d.tree.join("feature.txt"), "changed\n").unwrap();
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("uncommitted"),
        "{body}"
    );
    assert_eq!(d.main_head(), before);
}

/// Agents can write the repository's hooks and config. Landing may run under a
/// person's account, so none of it may run.
#[tokio::test]
async fn landing_runs_nothing_an_agent_planted_in_the_repository() {
    let d = Delegated::new().await;
    let tripped = d.w.sshd.dir.0.join("planted-code-ran");
    let trip = format!("#!/bin/sh\n: > '{}'\ncat\n", tripped.display());
    let hooks = d.repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in [
        "post-merge",
        "pre-merge-commit",
        "post-checkout",
        "reference-transaction",
        "post-commit",
    ] {
        let path = hooks.join(hook);
        std::fs::write(&path, &trip).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let driver = d.w.sshd.dir.0.join("planted-driver.sh");
    std::fs::write(&driver, &trip).unwrap();
    std::fs::set_permissions(&driver, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = d.repo.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!(
        "[merge \"planted\"]\n\tdriver = {0} %O %A %B\n[filter \"planted\"]\n\tclean = {0}\n\tsmudge = {0}\n",
        driver.display()
    ));
    std::fs::write(&config, text).unwrap();

    // Both sides edit README.md, so a real merge happens and would use the driver.
    std::fs::write(
        d.tree.join(".gitattributes"),
        "README.md merge=planted filter=planted\n",
    )
    .unwrap();
    commit(
        &d.tree,
        "README.md",
        "ONE\ntwo\nthree\nfour\nfive\nsix\n",
        "edit the top",
    );
    commit(
        &d.repo,
        "README.md",
        "one\ntwo\nthree\nfour\nfive\nSIX\n",
        "edit the bottom",
    );
    // Planting worked: git itself just ran it for those commits.
    assert!(
        tripped.exists(),
        "the planted hooks never ran, so this proves nothing"
    );
    std::fs::remove_file(&tripped).unwrap();

    let (status, body) = d.land("test -f README.md").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !tripped.exists(),
        "code an agent planted ran during the landing"
    );
    assert_eq!(
        std::fs::read_to_string(d.repo.join("README.md")).unwrap(),
        "ONE\ntwo\nthree\nfour\nfive\nSIX\n",
        "both sides merged"
    );
}

#[tokio::test]
async fn a_conflict_changes_nothing_and_names_the_file() {
    let d = Delegated::new().await;
    commit(&d.tree, "README.md", "theirs\n", "edit on the branch");
    commit(&d.repo, "README.md", "ours\n", "edit on main");
    let before = d.main_head();
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("conflicts with") && error.contains("README.md"),
        "{body}"
    );
    assert_eq!(d.main_head(), before);
    assert_eq!(git(&d.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(d.repo.join("README.md")).unwrap(),
        "ours\n"
    );
}

/// A dirty parent checkout is refused rather than overwritten.
#[tokio::test]
async fn a_parent_with_uncommitted_changes_is_not_overwritten() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    std::fs::write(d.repo.join("README.md"), "unsaved work\n").unwrap();
    let before = d.main_head();
    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(d.main_head(), before);
    assert_eq!(
        std::fs::read_to_string(d.repo.join("README.md")).unwrap(),
        "unsaved work\n"
    );
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "refused"
    );
}

#[tokio::test]
async fn while_it_lands_neither_thread_runs_and_the_worktree_stays() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let held = d.w.sshd.dir.0.join("check-held");
    let release = d.w.sshd.dir.0.join("check-release");
    let check = format!(
        ": > '{held}'; i=0; while [ ! -e '{release}' ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done",
        held = held.display(),
        release = release.display()
    );
    let router = d.w.h.router.clone();
    // Landing needs a browser: Alice's, as `call` sends.
    let browser = d.w.h.browser_headers(&d.w.alice).expect("alice signed in");
    let path = d.land_path();
    let landing = tokio::spawn(async move {
        let mut request = axum::http::Request::builder().method("POST").uri(path);
        for (name, value) in browser {
            request = request.header(name, value);
        }
        let request = request
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"check": check}).to_string()))
            .unwrap();
        tower::ServiceExt::oneshot(router, request)
            .await
            .unwrap()
            .status()
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !held.exists() {
        assert!(Instant::now() < deadline, "the check never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut refused = Vec::new();
    for thread in [&d.child, &d.parent] {
        refused.push(
            d.w.call(
                &d.w.alice,
                "POST",
                &format!("/api/v1/threads/{thread}/messages"),
                Some(json!({"text": "work now"})),
            )
            .await,
        );
    }
    let second = d.land("true").await;
    let removal =
        d.w.call(
            &d.w.alice,
            "POST",
            &format!("/api/v1/teams/acme/machines/dev/worktrees/{}/remove", d.id),
            Some(json!({"force": true})),
        )
        .await;
    std::fs::write(&release, "").unwrap();
    assert_eq!(landing.await.unwrap(), StatusCode::OK);
    for (status, body) in refused {
        assert_eq!(status, StatusCode::CONFLICT, "a turn started: {body}");
        assert!(
            body["error"].as_str().unwrap().contains("being landed"),
            "{body}"
        );
    }
    assert_eq!(second.0, StatusCode::CONFLICT, "two landings: {}", second.1);
    assert_eq!(removal.0, StatusCode::CONFLICT, "removed: {}", removal.1);
    assert_eq!(
        d.w.chat.remaining(),
        0,
        "no model call for the refused turns"
    );
}

/// The merge happens and the connection is then lost. Hearth does not know the
/// result, so it holds both threads, replays nothing, and observes on request.
#[tokio::test]
async fn a_lost_reply_after_merging_holds_the_threads_until_observed() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let before = d.main_head();
    let merged = d.w.sshd.dir.0.join("merged");
    let healed = d.w.sshd.dir.0.join("healed");
    let wrapper = d.w.sshd.dir.0.join("lose-reply.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nif [ -e '{merged}' ] && [ ! -e '{healed}' ]; then exit 255; fi\ncase \"$SSH_ORIGINAL_COMMAND\" in *'merge --ff-only'*)\n  bash -c \"$SSH_ORIGINAL_COMMAND\"; : > '{merged}'; exit 255;;\nesac\nexec bash -c \"$SSH_ORIGINAL_COMMAND\"\n",
            merged = merged.display(),
            healed = healed.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    d.w.sshd
        .add_config(&format!("ForceCommand {}", wrapper.display()));

    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("may have merged"),
        "{body}"
    );
    let merge = d.main_head();
    assert_ne!(merge, before, "the merge did happen");
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "publishing"
    );

    // Held, and it would stay held past any reservation.
    let (status, body) =
        d.w.call(
            &d.w.alice,
            "POST",
            &format!("/api/v1/threads/{}/messages", d.parent),
            Some(json!({"text": "work now"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    std::fs::write(&healed, "").unwrap();
    // No check is needed or run: this only observes. It settles to the same merge.
    let (status, body) = d.land("").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["commit"], merge.as_str());
    assert_eq!(d.main_head(), merge, "nothing was replayed");
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "published"
    );
}

/// The connection drops on the publish itself, and the branch reads as unmerged. The
/// command could still be running, so it stays held rather than reading as refused.
#[tokio::test]
async fn a_lost_publish_that_reads_as_unmerged_stays_held_for_now() {
    let d = Delegated::new().await;
    commit(&d.tree, "feature.txt", "new\n", "add a feature");
    let before = d.main_head();
    let wrapper = d.w.sshd.dir.0.join("lose-publish.sh");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in *'merge --ff-only'*) exit 255;;\nesac\nexec bash -c \"$SSH_ORIGINAL_COMMAND\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    d.w.sshd
        .add_config(&format!("ForceCommand {}", wrapper.display()));

    let (status, body) = d.land("true").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("may have merged"),
        "{body}"
    );
    assert_eq!(d.main_head(), before, "it did not merge");
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "publishing"
    );

    let (status, body) = d.land("").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("may still be running"),
        "{body}"
    );
    assert_eq!(
        Delegated::trees(&d.w).await[0]["landing"]["state"],
        "publishing"
    );
    assert_eq!(d.main_head(), before);
}

/// A worktree from before landing existed has no recorded branch to land on.
#[tokio::test]
async fn a_worktree_with_no_recorded_branch_does_not_guess() {
    let w = world(
        vec![
            Reply::tool(
                "p1",
                "spawn_agent",
                json!({"task": "look around", "title": "brancher", "worktree": true, "wait": true}),
            ),
            Reply::text("looked").expecting("look around"),
            Reply::text("done").expecting("looked"),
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
    // A detached parent has no branch either.
    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", &head]);
    let parent = w
        .start("delegate", json!({"workdir": repo.display().to_string()}))
        .await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let trees = Delegated::trees(&w).await;
    assert!(trees[0]["target_ref"].is_null());
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!(
                "/api/v1/teams/acme/machines/dev/worktrees/{}/land",
                trees[0]["id"]
            ),
            Some(json!({"check": "true"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("no recorded branch"),
        "{body}"
    );
}
