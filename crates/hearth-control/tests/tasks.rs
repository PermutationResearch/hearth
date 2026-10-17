//! The task graph of a machine (Threads plan piece 5, T-D11): the agent's
//! five tools, what people see and release, and the rules the database
//! keeps.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::{Value, json};

fn outputs(results: &[Value]) -> Vec<String> {
    results
        .iter()
        .map(|r| r["output"].as_str().unwrap_or("").to_owned())
        .collect()
}

#[tokio::test]
async fn the_graph_answers_what_is_ready_and_keeps_what_was_done() {
    let w = world(
        vec![
            Reply::tool("a1", "task_add", json!({"title": "build"}))
                .and_tool(
                    "a2",
                    "task_add",
                    json!({"title": "test", "blocked_by": [1]}),
                )
                .and_tool(
                    "a3",
                    "task_add",
                    json!({"title": "ship", "blocked_by": [1, 2], "parent": 1}),
                )
                .and_tool("r1", "task_ready", json!({})),
            Reply::tool("c1", "task_claim", json!({"id": 2})).and_tool(
                "c2",
                "task_claim",
                json!({"id": 1}),
            ),
            Reply::tool(
                "x1",
                "task_close",
                json!({"id": 1, "outcome": "done", "note": "cargo build passed"}),
            )
            .and_tool("r2", "task_ready", json!({}))
            .and_tool("s1", "task_show", json!({"id": 3})),
            Reply::text("build is done; test is next").expecting("#2 test"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("plan the release", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let out = outputs(&w.results(&id).await);
    assert_eq!(
        out[0..3],
        ["Added task #1.", "Added task #2.", "Added task #3."]
    );
    assert_eq!(out[3], "#1 build", "only the unblocked task is ready");
    assert!(out[4].contains("blocked by #1"), "{}", out[4]);
    assert_eq!(out[5], "You hold task #1.");
    assert_eq!(out[6], "Closed task #1 as done.");
    assert_eq!(
        out[7], "#2 test",
        "closing #1 freed #2, but #3 still waits on #2"
    );
    assert!(
        out[8].contains("blocked by: #1 (done), #2 (open)") && out[8].contains("part of #1"),
        "{}",
        out[8]
    );

    // People see the same graph.
    let (status, open) = w
        .call(&w.bob, "GET", "/api/v1/teams/acme/machines/dev/tasks", None)
        .await;
    assert_eq!(status, StatusCode::OK, "a viewer sees the tasks");
    let open: Vec<(i64, bool)> = open
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["id"].as_i64().unwrap(), t["ready"].as_bool().unwrap()))
        .collect();
    assert_eq!(open, [(2, true), (3, false)]);
    let (_, all) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks?all=true",
            None,
        )
        .await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    let (_, one) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks/1",
            None,
        )
        .await;
    assert_eq!(one["status"], "done");
    assert_eq!(one["note"], "cargo build passed");
    let history: Vec<&str> = one["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(history, ["created", "claimed", "closed"]);
    let stranger = w.h.login("mallory").await;
    let (status, _) = w
        .call(
            &stranger,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_claim_holds_while_its_thread_works_and_then_can_be_taken_over() {
    let w = world(
        vec![
            // Thread A claims #1, then pauses on an approval: still working.
            Reply::tool("a1", "task_add", json!({"title": "migrate"})).and_tool(
                "a2",
                "task_claim",
                json!({"id": 1}),
            ),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            // Thread B cannot take it, and cannot close it.
            Reply::tool("b1", "task_claim", json!({"id": 1})).and_tool(
                "b2",
                "task_close",
                json!({"id": 1, "outcome": "dropped", "note": "mine now"}),
            ),
            Reply::text("A has it"),
            // After A stops, its claim is stale and B takes over.
            Reply::tool("b3", "task_claim", json!({"id": 1})),
            Reply::text("B has it"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let a = w.start("migrate the database", json!({})).await;
    assert_eq!(w.settled(&a).await["state"], "waiting_approval");
    let b = w.start("help with the migration", json!({})).await;
    w.settled(&b).await;
    let refused = outputs(&w.results(&b).await);
    assert!(
        refused[0].contains(&format!("claimed by thread {a}")),
        "{}",
        refused[0]
    );
    assert!(refused[1].contains("still working on it"), "{}", refused[1]);

    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{a}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{b}/messages"),
        Some(json!({"text": "now?"})),
    )
    .await;
    w.settled(&b).await;
    assert_eq!(outputs(&w.results(&b).await)[2], "You hold task #1.");
    let (_, task) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks/1",
            None,
        )
        .await;
    assert_eq!(task["claimed_by"], b.as_str());
    let claims: Vec<Value> = task["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "claimed")
        .map(|e| e["detail"]["took_over"].clone())
        .collect();
    assert_eq!(claims, [Value::Null, json!(a)], "the takeover is on record");

    // A person releases a claim; a viewer may not.
    let release = "/api/v1/teams/acme/machines/dev/tasks/1/release";
    assert_eq!(
        w.call(&w.bob, "POST", release, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(&w.alice, "POST", release, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.call(&w.alice, "POST", release, None).await.0,
        StatusCode::CONFLICT
    );
    let (_, task) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks/1",
            None,
        )
        .await;
    assert!(task["claimed_by"].is_null());
    assert_eq!(
        task["events"].as_array().unwrap().last().unwrap()["kind"],
        "released"
    );
}

#[tokio::test]
async fn the_database_keeps_tasks_honest() {
    let w = world(
        vec![
            Reply::tool("a1", "task_add", json!({"title": "one"})).and_tool(
                "a2",
                "task_close",
                json!({"id": 1, "outcome": "done", "note": "ok"}),
            ),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("one task", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    for (sql, why) in [
        (
            "UPDATE machine_tasks SET title = 'two' WHERE id = 1",
            "only changes its claim and status",
        ),
        (
            "UPDATE machine_tasks SET status = 'open', closed_at = NULL, note = NULL WHERE id = 1",
            "is closed",
        ),
        ("DELETE FROM machine_tasks WHERE id = 1", "append"),
        ("DELETE FROM task_events", "append"),
    ] {
        let err = client.execute(sql, &[]).await.unwrap_err();
        assert!(format!("{err:?}").contains(why), "{sql}: {err:?}");
    }
    // A blocker must be older than what it blocks: no cycles.
    let machine: uuid::Uuid = client
        .query_one("SELECT machine_id FROM machine_tasks WHERE id = 1", &[])
        .await
        .unwrap()
        .get(0);
    let team: uuid::Uuid = client
        .query_one("SELECT team_id FROM machine_tasks WHERE id = 1", &[])
        .await
        .unwrap()
        .get(0);
    let two: i64 = client
        .query_one(
            "INSERT INTO machine_tasks (machine_id, team_id, title) VALUES ($1, $2, 'two') RETURNING id",
            &[&machine, &team],
        )
        .await
        .unwrap()
        .get(0);
    let err = client
        .execute(
            "INSERT INTO task_links (task_id, blocked_by) VALUES (1, $1)",
            &[&two],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("task_links_check"), "{err:?}");
    // Links and parents stay on one machine.
    let elsewhere: i64 = client
        .query_one(
            "INSERT INTO machine_tasks (machine_id, team_id, title) VALUES (gen_random_uuid(), $1, 'far') RETURNING id",
            &[&team],
        )
        .await
        .unwrap()
        .get(0);
    let err = client
        .execute(
            "INSERT INTO task_links (task_id, blocked_by) VALUES ($1, 1)",
            &[&elsewhere],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("different machines"), "{err:?}");
    let err = client
        .execute(
            "INSERT INTO machine_tasks (machine_id, team_id, title, parent_id) VALUES (gen_random_uuid(), $1, 'x', 1)",
            &[&team],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("as its parent"), "{err:?}");
}
