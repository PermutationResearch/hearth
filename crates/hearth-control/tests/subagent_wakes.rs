//! Subagents that wake their parent (docs/plans/thread-orchestration.md,
//! phase 1): one report for all of them, once, after every one has ended its
//! turn; a spawn request that starts one child however often it is issued;
//! and the recovery scan for a control plane that stopped before the wake.

mod common;

use std::process::Command;
use std::time::Duration;

use common::agent::{World, world};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

async fn children(w: &World, parent: &str) -> Vec<Value> {
    let (_, threads) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/threads",
            None,
        )
        .await;
    threads
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["parent_thread_id"] == parent)
        .cloned()
        .collect()
}

fn output(results: &[Value], call: &str) -> String {
    results
        .iter()
        .find(|r| r["call_id"] == call)
        .unwrap_or_else(|| panic!("no result for {call}: {results:?}"))["output"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn wakes(w: &World, parent: &str) -> Vec<Value> {
    w.events(parent)
        .await
        .into_iter()
        .filter(|(kind, _)| kind == "agents.ready")
        .map(|(_, payload)| payload)
        .collect()
}

#[tokio::test]
async fn waking_subagents_report_together_once_every_one_has_ended() {
    let w = world(
        vec![
            Reply::tool(
                "a",
                "spawn_agent",
                json!({"task": "part one", "title": "one", "wake": true}),
            )
            .and_tool(
                "b",
                "spawn_agent",
                json!({"task": "part two", "title": "two", "wake": true}),
            )
            .and_tool("pause", "bash", json!({"command": "sleep 1"})),
            // The children ask in either order, during the parent's pause:
            // one answers at once, the other works past the parent's turn.
            Reply::text("quick answer"),
            Reply::tool("long", "bash", json!({"command": "sleep 4"})),
            Reply::text("I wait for both.").expecting("End your turn"),
            Reply::text("slow answer"),
            Reply::text("both are done").expecting("quick answer"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let parent = w.start("split the work", json!({"mode": "auto"})).await;
    let thread = w.settled(&parent).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(
        w.chat.remaining(),
        0,
        "the parent was woken once, after both children, and answered"
    );
    let kids: Vec<String> = children(&w, &parent)
        .await
        .iter()
        .map(|kid| kid["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kids.len(), 2);

    let woken = wakes(&w, &parent).await;
    assert_eq!(woken.len(), 1, "one wake for both children: {woken:?}");
    let mut reported: Vec<String> = woken[0]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    reported.sort();
    let mut expected = kids.clone();
    expected.sort();
    assert_eq!(reported, expected, "the wake reports every waking child");
    let text = woken[0]["text"].as_str().unwrap();
    assert!(
        text.contains("quick answer")
            && text.contains("slow answer")
            && !text.contains("still working"),
        "the parent is woken only once every child has ended: {text}"
    );

    let client = w.h.db.connect().await;
    let ended: i64 = client
        .query_one(
            "SELECT max(machine_seq) FROM thread_events
              WHERE thread_id = ANY($1::text[]::uuid[]) AND kind = 'turn.completed'",
            &[&kids],
        )
        .await
        .unwrap()
        .get(0);
    let wake: i64 = client
        .query_one(
            "SELECT machine_seq FROM thread_events
              WHERE thread_id = $1::text::uuid AND kind = 'agents.ready'",
            &[&parent],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        wake > ended,
        "the parent is woken only after both children ended ({wake} vs {ended})"
    );
    let memory =
        w.h.app
            .threads
            .check_memory(parent.parse().unwrap())
            .await
            .unwrap();
    assert!(memory.ok(), "the wake replays into memory: {memory:?}");
    assert_eq!(
        w.h.app.threads.recover().await.unwrap(),
        0,
        "a later scan does not wake the parent again"
    );
}

#[tokio::test]
async fn a_wake_keeps_every_report_it_carries_whole() {
    let long = "x".repeat(8000);
    let w = world(
        vec![
            Reply::tool(
                "a",
                "spawn_agent",
                json!({"task": "part one", "title": "one", "wake": true}),
            )
            .and_tool(
                "b",
                "spawn_agent",
                json!({"task": "part two", "title": "two", "wake": true}),
            )
            .and_tool(
                "c",
                "spawn_agent",
                json!({"task": "part three", "title": "three", "wake": true}),
            )
            .and_tool(
                "d",
                "spawn_agent",
                json!({"task": "part four", "title": "four", "wake": true}),
            ),
            // The children and the parent's next step ask in any order.
            Reply::text(long.clone()),
            Reply::text(long.clone()),
            Reply::text(long.clone()),
            Reply::text(long.clone()),
            Reply::text(long.clone()),
            Reply::text("read them").expecting("did not fit here"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let parent = w.start("delegate", json!({"mode": "auto"})).await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let notifications = wakes(&w, &parent).await;
    assert_eq!(notifications.len(), 1, "{notifications:?}");
    let ids = notifications[0]["agents"].as_array().unwrap();
    assert_eq!(ids.len(), 4);
    let text = notifications[0]["text"].as_str().unwrap();
    assert!(text.chars().count() <= 32_500, "{}", text.chars().count());
    let opened: Vec<&str> = text
        .split("[report ")
        .skip(1)
        .filter_map(|part| part.split_once(" begins]").map(|(id, _)| id))
        .collect();
    assert_eq!(opened.len(), 3, "three of the four fit whole");
    for id in &opened {
        assert_eq!(
            text.matches(&format!("[report {id} ends]")).count(),
            1,
            "no fence is cut"
        );
    }
    let (_, left_out) = text.split_once("did not fit here").unwrap();
    let named = ids
        .iter()
        .filter(|id| left_out.contains(id.as_str().unwrap()))
        .count();
    assert_eq!(named, 1, "{left_out}");
    assert!(
        !text.contains("characters cut"),
        "whole reports are not cut"
    );
}

#[tokio::test]
async fn a_repeated_request_id_starts_no_second_subagent_or_worktree() {
    let spawn = || {
        json!({"task": "fix it", "title": "fixer", "worktree": true, "wait": true,
               "request_id": "fix-1"})
    };
    let w = world(
        vec![
            Reply::tool("s1", "spawn_agent", spawn()),
            Reply::text("fixed it").expecting("fix it"),
            // The same request again, as after a restart cut the first off.
            Reply::tool("s2", "spawn_agent", spawn()).expecting("fixed it"),
            Reply::text("done").expecting("already started"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let repo = w.sshd.work().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);

    let parent = w
        .start(
            "fix the bug",
            json!({"mode": "auto", "workdir": repo.display().to_string()}),
        )
        .await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    assert_eq!(w.chat.remaining(), 0);
    let kids = children(&w, &parent).await;
    assert_eq!(kids.len(), 1, "one child for one request: {kids:?}");
    let child = kids[0]["id"].as_str().unwrap();
    let results = w.results(&parent).await;
    let again = output(&results, "s2");
    assert!(
        again.contains(&format!("Subagent {child} (fixer) was already started"))
            && again.contains("fixed it"),
        "{again}"
    );
    let root = w.sshd.dir.0.join("worktrees");
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "the repeated request made no second worktree"
    );
    assert_eq!(git(&["worktree", "list"]).lines().count(), 2);
}

#[tokio::test]
async fn a_parent_names_each_spawn_request_once() {
    let w = world(
        vec![Reply::text("a"), Reply::text("b"), Reply::text("c")],
        Duration::from_secs(30),
    )
    .await;
    let parent = w.start("one", json!({})).await;
    let first = w.start("two", json!({})).await;
    let second = w.start("three", json!({})).await;
    w.settled(&parent).await;
    let client = w.h.db.connect().await;
    let record = |child: String| {
        let client = &client;
        let parent = parent.clone();
        async move {
            client
                .execute(
                    "INSERT INTO subagent_spawns (child_thread_id, parent_thread_id, request_id, wake)
                     VALUES ($1::text::uuid, $2::text::uuid, 'same', false)",
                    &[&child, &parent],
                )
                .await
        }
    };
    record(first).await.unwrap();
    let refused = record(second).await;
    assert_eq!(
        refused
            .as_ref()
            .err()
            .and_then(|e| e.code())
            .map(|c| c.code()),
        Some("23505"),
        "a second child under the same request_id must be refused: {refused:?}"
    );
}

#[tokio::test]
async fn recovery_wakes_a_parent_whose_control_plane_stopped_before_the_wake() {
    let w = world(
        vec![
            Reply::tool(
                "a",
                "spawn_agent",
                json!({"task": "part one", "title": "one", "wake": true}),
            ),
            // The child and the parent's next step ask in either order.
            Reply::text("answer"),
            Reply::text("answer"),
            Reply::text("reviewed it").expecting("System subagent notification"),
        ],
        Duration::from_secs(30),
    )
    .await;
    w.h.app.threads.stop_waking_after_runs_for_tests();
    let parent = w.start("delegate and yield", json!({"mode": "auto"})).await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    assert!(
        wakes(&w, &parent).await.is_empty(),
        "this control plane stopped before waking the parent"
    );
    assert_eq!(w.chat.remaining(), 1);
    let pool = hearth_control::db::pool(&w.h.db.url, 1).unwrap();
    let configs = vec![
        common::agent::model("chat", &w.chat),
        common::agent::model("small", &w.compressor),
    ];
    let recovery = common::agent::service(pool, &configs, w.lease, &w.key, &w.sshd, &w.deploys);
    let access: std::sync::Arc<dyn hearth_control::threads::MachineAccess> = w.h.app.clone();
    recovery.attach(std::sync::Arc::downgrade(&access));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), recovery.recover())
            .await
            .expect("wakeup stalled with one connection")
            .unwrap(),
        1,
        "the recovery scan wakes the parent"
    );
    tokio::time::timeout(Duration::from_secs(10), recovery.idle_for_tests())
        .await
        .expect("the woken parent did not finish");
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let notifications = wakes(&w, &parent).await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["agents"].as_array().unwrap().len(), 1);
    assert!(
        notifications[0]["text"]
            .as_str()
            .unwrap()
            .contains("answer")
    );
    assert_eq!(w.chat.remaining(), 0);
    assert_eq!(
        w.h.app.threads.recover().await.unwrap(),
        0,
        "and never wakes it twice"
    );
}
