//! The task graph of a machine (Threads plan piece 5, T-D11): the agent's
//! five tools, what people see and release, and the rules the database
//! keeps.

use crate::common;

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
async fn in_ask_mode_task_updates_run_and_a_write_still_waits() {
    let w = world(
        vec![
            Reply::tool("a1", "task_add", json!({"title": "build"}))
                .and_tool("c1", "task_claim", json!({"id": 1}))
                .and_tool(
                    "x1",
                    "task_close",
                    json!({"id": 1, "outcome": "done", "note": "built on ci"}),
                ),
            Reply::tool(
                "w1",
                "write_file",
                json!({"path": "out.txt", "content": "1\n"}),
            ),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("build it", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(
        w.call_state(&id, "a1").await,
        "done",
        "a task update runs without waiting in ask mode"
    );
    assert_eq!(w.call_state(&id, "c1").await, "done");
    assert_eq!(w.call_state(&id, "x1").await, "done");
    assert_eq!(
        outputs(&w.results(&id).await),
        [
            "Added task #1.",
            "You hold task #1.",
            "Closed task #1 as done."
        ]
    );
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(
        w.call_state(&id, "w1").await,
        "pending_approval",
        "a write to the machine still waits"
    );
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
    let (_, claimed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks/1",
            None,
        )
        .await;
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(
        claimed["ready"], false,
        "a live claim is not available to another thread"
    );
    let (status, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed.as_array().unwrap()[0]["ready"],
        false,
        "the task list must agree"
    );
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
    w.settled(&a).await;
    let (_, stale) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/tasks/1",
            None,
        )
        .await;
    assert_eq!(stale["state"], "stale");
    assert_eq!(stale["ready"], true, "a stale claim can be taken over");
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
    let thread: uuid::Uuid = client
        .query_one(
            "SELECT created_by_thread FROM machine_tasks WHERE id = 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let two: i64 = client
        .query_one(
            "INSERT INTO machine_tasks (machine_id, team_id, title, created_by_thread)
             VALUES ($1, $2, 'two', $3) RETURNING id",
            &[&machine, &team, &thread],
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
            "INSERT INTO machine_tasks (machine_id, team_id, title, created_by_thread)
             VALUES (gen_random_uuid(), $1, 'far', $2) RETURNING id",
            &[&team, &thread],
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
            "INSERT INTO machine_tasks (machine_id, team_id, title, parent_id, created_by_thread)
             VALUES (gen_random_uuid(), $1, 'x', 1, $2)",
            &[&team, &thread],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("as its parent"), "{err:?}");
    // One creator, a thread or a person, and it never changes.
    let alice: uuid::Uuid = client
        .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
        .await
        .unwrap()
        .get(0);
    let nobody = client
        .execute(
            "INSERT INTO machine_tasks (machine_id, team_id, title) VALUES ($1, $2, 'nobody')",
            &[&machine, &team],
        )
        .await
        .unwrap_err();
    let both = client
        .execute(
            "INSERT INTO machine_tasks (machine_id, team_id, title, created_by_thread, created_by_user)
             VALUES ($1, $2, 'both', $3, $4)",
            &[&machine, &team, &thread, &alice],
        )
        .await
        .unwrap_err();
    for err in [nobody, both] {
        assert!(
            format!("{err:?}").contains("machine_tasks_one_creator"),
            "{err:?}"
        );
    }
    let err = client
        .execute(
            "UPDATE machine_tasks SET created_by_user = $1 WHERE id = $2",
            &[&alice, &two],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("only changes its claim and status"),
        "{err:?}"
    );
    // A closed task names exactly one closer.
    let err = client
        .execute(
            "UPDATE machine_tasks SET status = 'done', note = 'n', closed_at = now() WHERE id = $1",
            &[&two],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("machine_tasks_one_closer"),
        "{err:?}"
    );
}

/// The id of a person by login, as the database knows them.
async fn user_id(w: &common::agent::World, login: &str) -> uuid::Uuid {
    w.h.db
        .connect()
        .await
        .query_one("SELECT id FROM users WHERE oidc_subject = $1", &[&login])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn people_add_and_close_tasks_with_the_agents_rules() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let tasks = "/api/v1/teams/acme/machines/dev/tasks";
    let (status, build) = w
        .call(
            &w.alice,
            "POST",
            tasks,
            Some(json!({"title": "build", "detail": "cargo build"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{build}");
    let build = build["id"].as_i64().unwrap();
    let (status, ship) = w
        .call(
            &w.alice,
            "POST",
            tasks,
            Some(json!({"title": "ship", "blocked_by": [build], "parent": build})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{ship}");
    assert_eq!(ship["state"], "blocked", "{ship}");
    assert_eq!(ship["open_blockers"], json!([build]));
    let ship = ship["id"].as_i64().unwrap();

    // The graph records the person, and what each task unblocks.
    let alice = user_id(&w, "alice").await;
    let (_, one) = w
        .call(&w.alice, "GET", &format!("{tasks}/{build}"), None)
        .await;
    assert_eq!(one["events"][0]["kind"], "created");
    assert_eq!(one["events"][0]["user"], json!(alice));
    assert!(
        one["events"][0]["user_name"]
            .as_str()
            .is_some_and(|n| !n.is_empty()),
        "the history names the person: {one}"
    );
    assert!(one["events"][0]["thread"].is_null(), "{one}");
    let (_, open) = w.call(&w.alice, "GET", tasks, None).await;
    let rows: Vec<(i64, &str, i64)> = open
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["id"].as_i64().unwrap(),
                t["state"].as_str().unwrap(),
                t["unblocks"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [(build, "ready", 1), (ship, "blocked", 0)]);

    // A viewer, and a team admin with no role on the machine, cannot write.
    for who in [&w.bob, &w.carol] {
        let (status, body) = w
            .call(who, "POST", tasks, Some(json!({"title": "sneak"})))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) = w
            .call(
                who,
                "POST",
                &format!("{tasks}/{build}/close"),
                Some(json!({"outcome": "done", "note": "no"})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }

    // Links stay on one machine.
    let (status, ci) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "ci", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{ci}");
    let (_, far) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/ci/tasks",
            Some(json!({"title": "far"})),
        )
        .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            tasks,
            Some(json!({"title": "near", "blocked_by": [far["id"]]})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Closing needs an outcome and a note, and closes once.
    for bad in [
        json!({"outcome": "maybe", "note": "x"}),
        json!({"outcome": "done", "note": " "}),
    ] {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                &format!("{tasks}/{build}/close"),
                Some(bad),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    let close = format!("{tasks}/{build}/close");
    let done = json!({"outcome": "done", "note": "built by hand"});
    assert_eq!(
        w.call(&w.alice, "POST", &close, Some(done.clone())).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.call(&w.alice, "POST", &close, Some(done)).await.0,
        StatusCode::CONFLICT,
        "a closed task stays closed"
    );
    let (_, one) = w
        .call(&w.alice, "GET", &format!("{tasks}/{build}"), None)
        .await;
    let closed = one["events"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(closed["kind"], "closed");
    assert_eq!(closed["user"], json!(alice));
    let (_, now) = w
        .call(&w.alice, "GET", &format!("{tasks}/{ship}"), None)
        .await;
    assert_eq!(now["state"], "ready", "closing build freed ship");
}

#[tokio::test]
async fn a_thread_started_on_a_task_holds_it_from_the_first_moment() {
    let w = world(
        vec![
            // The first thread waits on an outside call, so its claim holds.
            Reply::tool("d1", "deploy", json!({"env": "prod"})).expecting("holds the task's claim"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let tasks = "/api/v1/teams/acme/machines/dev/tasks";
    let (_, build) = w
        .call(&w.alice, "POST", tasks, Some(json!({"title": "build"})))
        .await;
    let build = build["id"].as_i64().unwrap();
    let (_, deploy) = w
        .call(
            &w.alice,
            "POST",
            tasks,
            Some(json!({"title": "deploy", "detail": "to prod", "blocked_by": [build]})),
        )
        .await;
    let deploy = deploy["id"].as_i64().unwrap();
    let start = format!("{tasks}/{deploy}/start");

    let (status, body) = w.call(&w.alice, "POST", &start, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "a blocked task: {body}");
    assert_eq!(
        w.call(&w.bob, "POST", &start, Some(json!({}))).await.0,
        StatusCode::FORBIDDEN,
        "a viewer cannot start one"
    );
    w.call(
        &w.alice,
        "POST",
        &format!("{tasks}/{build}/close"),
        Some(json!({"outcome": "done", "note": "built on ci"})),
    )
    .await;

    // Two starts of the same task at once: one thread gets it. A lock held on
    // the task's row lets both get past the early readiness check and meet
    // at the claim, inside their threads' creating transactions.
    let mut holder = w.h.db.connect().await;
    let hold = holder.transaction().await.unwrap();
    hold.execute(
        "SELECT 1 FROM machine_tasks WHERE id = $1 FOR UPDATE",
        &[&deploy],
    )
    .await
    .unwrap();
    let first = w.call(&w.alice, "POST", &start, Some(json!({"message": "please"})));
    let second = w.call(&w.alice, "POST", &start, Some(json!({"message": "please"})));
    let release = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        hold.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(first, second, release);
    let mut outcomes = [first.0, second.0];
    outcomes.sort();
    assert_eq!(
        outcomes,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "one start wins the task and the other is refused: {} {}",
        first.1,
        second.1
    );
    let thread = if first.0 == StatusCode::CREATED {
        first.1
    } else {
        second.1
    };
    let id = thread["id"].as_str().unwrap().to_owned();
    assert_eq!(thread["mode"], "ask", "a person's thread starts in ask");
    assert_eq!(thread["title"], format!("#{deploy} deploy"));
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let threads =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM threads WHERE title LIKE '#%'", &[])
            .await
            .unwrap()
            .get::<_, i64>(0);
    assert_eq!(threads, 1, "the refused start made no thread");

    // The task names the thread, and its brief carried the blocker's note.
    let (_, task) = w
        .call(&w.alice, "GET", &format!("{tasks}/{deploy}"), None)
        .await;
    assert_eq!(task["claimed_by"], id.as_str());
    assert_eq!(task["state"], "claimed");
    let kinds: Vec<&str> = task["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["created", "claimed"]);
    let first_message = w
        .events(&id)
        .await
        .into_iter()
        .find(|(kind, _)| kind == "user.message")
        .unwrap()
        .1;
    let text = first_message["text"].as_str().unwrap();
    assert!(text.starts_with("please\n\n"), "{text}");
    assert!(
        text.contains(&format!("Work on task #{deploy}: deploy")),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{build} build (done): built on ci")),
        "{text}"
    );

    // While that thread works, no one can start the task again, and a person
    // cannot close it.
    let (status, body) = w.call(&w.alice, "POST", &start, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"].as_str().unwrap().contains(&id), "{body}");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{tasks}/{deploy}/close"),
            Some(json!({"outcome": "dropped", "note": "not now"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a person cannot close a task a working thread holds: {body}"
    );
    assert!(body["error"].as_str().unwrap().contains(&id), "{body}");
}

#[tokio::test]
async fn the_team_list_shows_tasks_by_machine_role() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let tasks = "/api/v1/teams/acme/machines/dev/tasks";
    let (_, a) = w
        .call(&w.alice, "POST", tasks, Some(json!({"title": "a"})))
        .await;
    let a = a["id"].as_i64().unwrap();
    let (_, b) = w
        .call(
            &w.alice,
            "POST",
            tasks,
            Some(json!({"title": "b", "blocked_by": [a]})),
        )
        .await;
    let b = b["id"].as_i64().unwrap();
    let listed = |token: String, query: &'static str| {
        let w = &w;
        async move {
            let (status, body) = w
                .call(
                    &token,
                    "GET",
                    &format!("/api/v1/teams/acme/tasks{query}"),
                    None,
                )
                .await;
            (status, body)
        }
    };
    let (status, body) = listed(w.alice.clone(), "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["truncated"], false);
    let rows: Vec<(i64, &str, &str, i64)> = body["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["id"].as_i64().unwrap(),
                t["machine"].as_str().unwrap(),
                t["state"].as_str().unwrap(),
                t["unblocks"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [(a, "dev", "ready", 1), (b, "dev", "blocked", 0)]);
    let (_, blocked) = listed(w.alice.clone(), "?state=blocked").await;
    assert_eq!(blocked["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(blocked["tasks"][0]["id"], b);
    let (status, _) = listed(w.alice.clone(), "?state=soon").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, elsewhere) = listed(w.alice.clone(), "?machine=ci").await;
    assert_eq!(elsewhere["tasks"], json!([]));
    let (_, viewer) = listed(w.bob.clone(), "").await;
    assert_eq!(
        viewer["tasks"].as_array().unwrap().len(),
        2,
        "bob views dev"
    );
    let (status, admin) = listed(w.carol.clone(), "").await;
    assert_eq!(status, StatusCode::OK, "{admin}");
    assert_eq!(
        admin["tasks"],
        json!([]),
        "a team admin with no role on dev sees none of its tasks"
    );
}
