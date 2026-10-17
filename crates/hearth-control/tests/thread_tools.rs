//! Threads with tools (Threads plan piece 3): calls run in the machine over
//! real SSH with a per-call certificate; `auto` runs what stays inside the
//! machine and waits for a person on what leaves it; `ask` waits on every
//! change; timeouts and cancels kill the whole process group; a call cut
//! short by a restart is never run twice; papercuts are captured. The
//! "machine" is a local sshd that trusts the harness CA.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use common::sshd::{TestSshd, kill, processes};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{MachineAccess, SshOverride, Threads};
use hearth_control::tools::{Class, Extra, Spec};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};

fn model(name: &str, server: &ScriptedModel) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: server.base_url(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        max_output_tokens: 1024,
        timeout_secs: 10,
    }
}

struct World {
    h: Harness,
    sshd: TestSshd,
    chat: ScriptedModel,
    compressor: ScriptedModel,
    key: AgentKey,
    deploys: Arc<AtomicUsize>,
    lease: Duration,
    admin: String,
    alice: String,
    bob: String,
    carol: String,
}

/// An outside tool standing for anything that leaves the machine.
fn deploy_tool(count: Arc<AtomicUsize>) -> Extra {
    Extra {
        spec: Spec {
            name: "deploy",
            description: "Deploy the project to an environment.",
            parameters: json!({
                "type": "object",
                "properties": {"env": {"type": "string"}},
                "required": ["env"]
            }),
            class: Class::Outside,
            changes: true,
            machine: false,
        },
        run: Arc::new(move |args: &Value| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(format!("deployed {}", args["env"].as_str().unwrap_or("?")))
        }),
    }
}

fn service(
    pool: deadpool_postgres::Pool,
    configs: &[ModelConfig],
    lease: Duration,
    key: &AgentKey,
    sshd: &TestSshd,
    deploys: &Arc<AtomicUsize>,
) -> Threads {
    Threads::new(
        pool,
        Models::from_config(configs, Some("chat"), Some("small")).unwrap(),
        lease,
    )
    .with_agent_key(key.clone())
    .with_ssh_override(SshOverride {
        addr: sshd.addr,
        user: sshd.user.clone(),
        host_key: sshd.host_key.clone(),
    })
    .with_extra_tool(deploy_tool(deploys.clone()))
}

/// Team acme: alice (member) owns machine `dev`; bob is a member with a
/// viewer grant; carol is a team admin.
async fn world(chat: Vec<Reply>, lease: Duration) -> World {
    let chat = ScriptedModel::start(chat).await.unwrap();
    let compressor = ScriptedModel::start(vec![]).await.unwrap();
    let configs = vec![model("chat", &chat), model("small", &compressor)];
    let deploys = Arc::new(AtomicUsize::new(0));
    let mut parts = None;
    let h = {
        let deploys = deploys.clone();
        let parts = &mut parts;
        Harness::with_threads_and_keys(move |pool, keys| {
            let sshd = TestSshd::start(&keys.join("user_ca.pub"));
            let key = AgentKey::ensure(&sshd.dir.0.join("agent_ed25519")).unwrap();
            let threads = service(pool, &configs, lease, &key, &sshd, &deploys);
            *parts = Some((sshd, key));
            threads
        })
        .await
    };
    let (sshd, key) = parts.unwrap();
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let carol = h.login("carol").await;
    let w = World {
        h,
        sshd,
        chat,
        compressor,
        key,
        deploys,
        lease,
        admin,
        alice,
        bob,
        carol,
    };
    let admin = w.admin.clone();
    let (status, body) = w
        .call(
            &admin,
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for (email, role) in [
        ("alice@example.test", "member"),
        ("bob@example.test", "member"),
        ("carol@example.test", "admin"),
    ] {
        let (status, body) = w
            .call(
                &admin,
                "POST",
                "/api/v1/teams/acme/members",
                Some(json!({"email": email, "role": role})),
            )
            .await;
        assert!(status.is_success(), "{email}: {status} {body}");
    }
    let (status, m) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    w.grant("bob", "viewer").await;
    let client = w.h.db.connect().await;
    let principal: String = client
        .query_one(
            "SELECT host_machine_name FROM machines WHERE name = 'dev'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    w.sshd.allow(&principal);
    w
}

impl World {
    async fn call(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, value, _) = self
            .h
            .send(
                method,
                uri,
                &[("authorization", &format!("Bearer {token}"))],
                body,
            )
            .await;
        (status, value)
    }

    async fn grant(&self, who: &str, role: &str) {
        let (status, body) = self
            .call(
                &self.alice,
                "PUT",
                &format!("/api/v1/teams/acme/machines/dev/grants/{who}@example.test"),
                Some(json!({"role": role})),
            )
            .await;
        assert!(status.is_success(), "grant {who} {role}: {status} {body}");
    }

    /// Start a thread as `token` in the test workdir; extra fields merge in.
    async fn start_as(&self, token: &str, message: &str, extra: Value) -> String {
        let mut body =
            json!({"message": message, "workdir": self.sshd.work().display().to_string()});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (status, thread) = self
            .call(
                token,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{thread}");
        thread["id"].as_str().unwrap().to_owned()
    }

    async fn start(&self, message: &str, extra: Value) -> String {
        self.start_as(&self.alice.clone(), message, extra).await
    }

    async fn settled(&self, id: &str) -> Value {
        self.h.app.threads.idle_for_tests().await;
        self.thread(id).await
    }

    async fn thread(&self, id: &str) -> Value {
        self.call(&self.alice, "GET", &format!("/api/v1/threads/{id}"), None)
            .await
            .1
    }

    async fn events(&self, id: &str) -> Vec<(String, Value)> {
        let client = self.h.db.connect().await;
        client
            .query(
                "SELECT kind, payload FROM thread_events WHERE thread_id = $1::text::uuid ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect()
    }

    async fn kinds(&self, id: &str) -> Vec<String> {
        self.events(id).await.into_iter().map(|(k, _)| k).collect()
    }

    async fn calls(&self, id: &str) -> Vec<Value> {
        self.call(
            &self.alice,
            "GET",
            &format!("/api/v1/threads/{id}/tool-calls"),
            None,
        )
        .await
        .1
        .as_array()
        .unwrap()
        .clone()
    }

    async fn call_state(&self, id: &str, call: &str) -> String {
        self.calls(id)
            .await
            .iter()
            .find(|c| c["call_id"] == call)
            .unwrap_or_else(|| panic!("no call {call}"))["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn decide(&self, token: &str, id: &str, call: &str, verb: &str) -> StatusCode {
        self.call(
            token,
            "POST",
            &format!("/api/v1/threads/{id}/tool-calls/{call}/{verb}"),
            None,
        )
        .await
        .0
    }

    async fn results(&self, id: &str) -> Vec<Value> {
        self.events(id)
            .await
            .into_iter()
            .filter(|(k, _)| k == "tool.result")
            .map(|(_, p)| p)
            .collect()
    }

    async fn papercuts(&self, all: bool) -> Vec<Value> {
        let (status, body) = self
            .call(
                &self.alice,
                "GET",
                &format!("/api/v1/teams/acme/papercuts?all={all}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array().unwrap().clone()
    }

    async fn papercut(&self, kind: &str) -> Option<Value> {
        self.papercuts(true)
            .await
            .into_iter()
            .find(|p| p["kind"] == kind)
    }

    async fn wait_for(&self, id: &str, kind: &str) {
        for _ in 0..500 {
            if self.kinds(id).await.iter().any(|k| k == kind) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no {kind} in {:?}", self.kinds(id).await);
    }
}

fn tools_offered(request: &hearth_testmodel::Recorded) -> Vec<String> {
    request.body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn auto_mode_runs_inside_tools_on_the_machine() {
    let w = world(
        vec![
            Reply::tool(
                "c1",
                "bash",
                json!({"command": "printf 'hi\\n' > note.txt && pwd"}),
            ),
            Reply::tool(
                "c2",
                "edit_file",
                json!({"path": "note.txt", "old": "hi", "new": "hello"}),
            )
            .expecting("exit 0"),
            Reply::tool("c3", "read_file", json!({"path": "note.txt"})),
            Reply::text("note.txt now says hello").expecting("hello"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a note", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(thread["mode"], "auto", "auto is the default");
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("note.txt")).unwrap(),
        "hello\n"
    );
    let kinds = w.kinds(&id).await;
    assert!(!kinds.contains(&"tool.pending".to_owned()), "{kinds:?}");
    assert_eq!(kinds.last().unwrap(), "turn.completed");
    for call in ["c1", "c2", "c3"] {
        assert_eq!(w.call_state(&id, call).await, "done");
    }
    let results = w.results(&id).await;
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains(&w.sshd.work().display().to_string()),
        "commands start in the thread's workdir: {}",
        results[0]["output"]
    );

    let requests = w.chat.requests();
    assert_eq!(requests.len(), 4);
    let system = requests[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains(&w.sshd.work().display().to_string()),
        "{system}"
    );
    assert!(system.contains("AGENTS.md"), "{system}");
    assert_eq!(
        tools_offered(&requests[0]),
        [
            "bash",
            "read_file",
            "write_file",
            "edit_file",
            "zoom",
            "date",
            "papercut",
            "deploy"
        ]
    );
    // Each machine call had its own certificate, recorded with its call.
    let client = w.h.db.connect().await;
    let ids: Vec<String> = client
        .query(
            "SELECT key_id FROM ssh_certificates ORDER BY issued_at",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(ids.len(), 3, "{ids:?}");
    for (key_id, call) in ids.iter().zip(["c1", "c2", "c3"]) {
        assert!(
            key_id.contains(&format!("thread={id} call={call}")),
            "{key_id}"
        );
    }
    // The memory keeps what the tools did, for the next turn.
    let memory: Vec<String> = client
        .query(
            "SELECT text FROM thread_memory_log WHERE thread_id = $1::text::uuid ORDER BY seq",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        memory.len(),
        5,
        "message, three tool entries, the answer: {memory:?}"
    );
    assert!(memory[3].starts_with("read_file "), "{}", memory[3]);
    assert!(memory[3].contains("hello"), "{}", memory[3]);
}

#[tokio::test]
async fn an_outside_call_waits_for_an_editor_and_runs_exactly_once() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("deployed to prod").expecting("deployed prod"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&id, "d1").await, "pending_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0, "nothing ran yet");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "and also"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a pause takes a decision first"
    );

    assert_eq!(
        w.decide(&w.bob, &id, "d1", "approve").await,
        StatusCode::FORBIDDEN,
        "a viewer cannot approve"
    );
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(w.call_state(&id, "d1").await, "done");
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::CONFLICT,
        "the first decision wins"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1, "and it ran once");
    let kinds = w.kinds(&id).await;
    let tail: Vec<&str> = kinds.iter().skip(3).map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "assistant.message",
            "tool.pending",
            "tool.approved",
            "tool.started",
            "tool.result",
            "assistant.message",
            "turn.completed"
        ]
    );
    let calls = w.calls(&id).await;
    assert_eq!(calls[0]["decided_by"], "alice@example.test");
    assert_eq!(calls[0]["class"], "outside");
}

#[tokio::test]
async fn a_denied_call_goes_back_to_the_model_as_denied() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("understood, not deploying").expecting("Denied by alice@example.test"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(w.call_state(&id, "d1").await, "denied");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
    let denied = w.papercut("denied").await.expect("a denial is friction");
    assert_eq!(denied["category"], "access");
}

#[tokio::test]
async fn ask_mode_waits_for_changes_but_not_for_reads() {
    let w = world(
        vec![
            Reply::tool("r1", "read_file", json!({"path": "plan.txt"})),
            Reply::tool(
                "w1",
                "write_file",
                json!({"path": "out.txt", "content": "written\n"}),
            )
            .expecting("the plan"),
            Reply::text("wrote out.txt"),
            Reply::tool(
                "w2",
                "write_file",
                json!({"path": "second.txt", "content": "2\n"}),
            ),
            Reply::text("wrote second.txt"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("plan.txt"), "the plan\n").unwrap();
    let id = w.start("follow the plan", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(
        w.call_state(&id, "r1").await,
        "done",
        "reads run in ask mode"
    );
    assert_eq!(w.call_state(&id, "w1").await, "pending_approval");
    assert!(!w.sshd.work().join("out.txt").exists());
    assert_eq!(
        w.decide(&w.alice, &id, "w1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("out.txt")).unwrap(),
        "written\n"
    );

    // People switch modes; a viewer cannot.
    let patch = |token: String, mode: &'static str| {
        let w = &w;
        let id = id.clone();
        async move {
            w.call(
                &token,
                "PATCH",
                &format!("/api/v1/threads/{id}"),
                Some(json!({"mode": mode})),
            )
            .await
        }
    };
    assert_eq!(patch(w.bob.clone(), "auto").await.0, StatusCode::FORBIDDEN);
    let (status, thread) = patch(w.alice.clone(), "auto").await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    assert_eq!(thread["mode"], "auto");
    assert_eq!(
        patch(w.alice.clone(), "yolo").await.0,
        StatusCode::BAD_REQUEST
    );
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "one more"})),
    )
    .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "in auto the write runs: {thread}");
    assert!(w.sshd.work().join("second.txt").exists());
}

#[tokio::test]
async fn a_timeout_kills_every_process_the_command_started() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "bash",
                json!({"command": "sleep 3001 & sleep 3002; echo never", "timeout_secs": 1}),
            ),
            Reply::text("it timed out").expecting("timed out after 1 s"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("wait", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "t1").await, "failed");
    let left = processes("^sleep 300[12]");
    kill("^sleep 300[12]");
    assert!(
        left.is_empty(),
        "the group was killed, background job included: {left:?}"
    );
    let out = w.results(&id).await[0]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!out.contains("never"), "{out}");
}

#[tokio::test]
async fn cancel_kills_a_running_command() {
    let w = world(
        vec![Reply::tool(
            "s1",
            "bash",
            json!({"command": "sleep 3003 & sleep 3004", "timeout_secs": 600}),
        )],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("wait a long time", json!({})).await;
    w.wait_for(&id, "tool.started").await;
    for _ in 0..250 {
        if processes("^sleep 300[34]").len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(processes("^sleep 300[34]").len(), 2, "both are running");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let thread = w.settled(&id).await;
    let left = processes("^sleep 300[34]");
    kill("^sleep 300[34]");
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "s1").await, "cancelled");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_cancel_ends_a_run_that_waits_for_approval() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let thread = w.thread(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "d1").await, "cancelled");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::CONFLICT
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again() {
    let lease = Duration::from_millis(1500);
    let w = world(
        vec![
            Reply::tool(
                "u1",
                "bash",
                json!({"command": "echo ran >> runs.log; sleep 3005", "timeout_secs": 600}),
            ),
            Reply::text("I will check the machine first").expecting("result is unknown"),
        ],
        lease,
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let log = w.sshd.work().join("runs.log");
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(log.exists(), "the command started");
    w.h.app.threads.crash_for_tests();
    kill("^sleep 3005");

    // Another control plane over the same database and machines.
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    tokio::time::sleep(lease + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;

    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "it ran once"
    );
    assert_eq!(w.call_state(&id, "u1").await, "uncertain");
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
    assert!(w.papercut("uncertain").await.is_some());
}

#[tokio::test]
async fn a_starter_who_lost_access_pauses_the_thread() {
    let w = world(
        vec![
            Reply::tool("b1", "bash", json!({"command": "true"})),
            Reply::text("back"),
        ],
        Duration::from_secs(30),
    )
    .await;
    w.grant("bob", "editor").await;
    let id = w
        .start_as(&w.bob.clone(), "check", json!({"mode": "ask"}))
        .await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "b1").await, "pending_approval");
    // Bob loses the machine while his thread waits; the owner approves.
    let (status, _) = w
        .call(
            &w.alice,
            "DELETE",
            "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(
        w.decide(&w.alice, &id, "b1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "paused_access", "{thread}");
    assert_eq!(w.call_state(&id, "b1").await, "failed");
    let (kind, payload) = w.events(&id).await.pop().unwrap();
    assert_eq!(kind, "turn.stopped");
    assert!(
        payload["reason"]
            .as_str()
            .unwrap()
            .contains("can no longer use the machine"),
        "{payload}"
    );
    let client = w.h.db.connect().await;
    let issued: i64 = client
        .query_one("SELECT count(*) FROM ssh_certificates", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(issued, 0, "no certificate for someone without access");

    // With access back, the thread goes on.
    w.grant("bob", "editor").await;
    let (status, _) = w
        .call(
            &w.bob,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "try again"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(w.settled(&id).await["state"], "idle");
}

#[tokio::test]
async fn friction_becomes_papercuts_counted_resolved_and_reopened() {
    let w = world(
        vec![
            Reply::tool(
                "e1",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "x"}),
            )
            .and_tool(
                "e2",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "y"}),
            )
            .and_tool(
                "p1",
                "papercut",
                json!({
                    "summary": "the image has no ripgrep",
                    "category": "environment",
                    "detail": "rg: command not found"
                }),
            ),
            Reply::tool("o1", "bash", json!({"command": "yes x | head -c 100000"})),
            Reply::text("done"),
            Reply::tool(
                "e3",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "z"}),
            ),
            Reply::text("still missing"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("a.txt"), "content\n").unwrap();
    let id = w.start("tidy up", json!({})).await;
    w.settled(&id).await;

    let edit = w.papercut("edit_no_match").await.expect("captured");
    assert_eq!(
        edit["occurrences"], 2,
        "two sightings, one papercut: {edit}"
    );
    let agent = w.papercut("agent").await.expect("the agent's report");
    assert_eq!(agent["summary"], "the image has no ripgrep");
    assert_eq!(agent["category"], "environment");
    let cut = w.papercut("output_cut").await.expect("captured");
    assert_eq!(cut["category"], "tool");
    let out = w.results(&id).await[3]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        out.contains("characters cut"),
        "the model is told what was cut"
    );
    assert!(out.chars().count() < 30_100, "{}", out.chars().count());

    // Team admins resolve; members cannot.
    let edit_id = edit["id"].as_i64().unwrap();
    let resolve = |token: String| {
        let w = &w;
        async move {
            w.call(
                &token,
                "POST",
                &format!("/api/v1/teams/acme/papercuts/{edit_id}/resolve"),
                Some(json!({"note": "documented edit_file's exact match"})),
            )
            .await
            .0
        }
    };
    assert_eq!(resolve(w.alice.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(resolve(w.carol.clone()).await, StatusCode::NO_CONTENT);
    assert!(
        !w.papercuts(false).await.iter().any(|p| p["id"] == edit_id),
        "resolved papercuts leave the open list"
    );
    let (status, _) = w
        .call(&w.bob, "GET", "/api/v1/teams/acme/papercuts", None)
        .await;
    assert_eq!(status, StatusCode::OK, "members see papercuts");

    // Seen again: open again, and counted.
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "once more"})),
    )
    .await;
    w.settled(&id).await;
    let edit = w.papercut("edit_no_match").await.unwrap();
    assert_eq!(edit["occurrences"], 3);
    assert_eq!(edit["reopened"], 1);
    assert!(edit["resolved_at_unix"].is_null(), "{edit}");
}

#[tokio::test]
async fn the_verify_command_sends_failures_back_until_it_passes() {
    let w = world(
        vec![
            Reply::text("all done"),
            Reply::tool("v1", "bash", json!({"command": "touch done.txt"}))
                .expecting("Hearth ran `test -f done.txt` and it failed"),
            Reply::text("now it is done"),
            // A second thread whose check never passes.
            Reply::text("one"),
            Reply::text("two"),
            Reply::text("three"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w
        .start("make done.txt", json!({"verify": "test -f done.txt"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let kinds = w.kinds(&id).await;
    assert_eq!(
        kinds.iter().filter(|k| *k == "verify.failed").count(),
        1,
        "{kinds:?}"
    );
    assert_eq!(
        &kinds[kinds.len() - 2..],
        ["verify.passed", "turn.completed"]
    );
    let system = w.chat.requests()[0].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(system.contains("`test -f done.txt`"), "{system}");

    let id = w.start("never passes", json!({"verify": "false"})).await;
    w.settled(&id).await;
    let kinds = w.kinds(&id).await;
    assert_eq!(
        kinds.iter().filter(|k| *k == "verify.failed").count(),
        3,
        "{kinds:?}"
    );
    let (kind, payload) = w.events(&id).await.pop().unwrap();
    assert_eq!(kind, "turn.failed");
    assert!(
        payload["error"].as_str().unwrap().contains("3 tries"),
        "{payload}"
    );
    assert_eq!(w.chat.remaining(), 0);
}

#[tokio::test]
async fn an_unknown_tool_fails_without_running_anything() {
    let w = world(
        vec![
            Reply::tool("x1", "launch_missiles", json!({})),
            Reply::text("sorry").expecting("There is no tool called launch_missiles"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do something", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "x1").await, "failed");
    assert!(!w.kinds(&id).await.contains(&"tool.started".to_owned()));
    assert_eq!(w.papercut("bad_call").await.unwrap()["category"], "model");
}

#[tokio::test]
async fn a_thread_rejects_a_bad_definition() {
    let w = world(vec![], Duration::from_secs(30)).await;
    for (body, why) in [
        (json!({"message": "x", "mode": "yolo"}), "mode"),
        (
            json!({"message": "x", "workdir": "relative/path"}),
            "workdir",
        ),
        (json!({"message": "x", "verify": " "}), "verify"),
    ] {
        let (status, error) = w
            .call(
                &w.alice,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {error}");
    }
}

#[tokio::test]
async fn only_a_running_tool_call_keeps_the_machine_awake() {
    let w = world(
        vec![
            Reply::tool("i1", "bash", json!({"command": "sleep 2.5"})),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::tool("i2", "bash", json!({"command": "echo awake"})),
            Reply::text("done").expecting("awake"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let backdate = || async {
        let client = w.h.db.connect().await;
        client
            .execute(
                "UPDATE machines SET idle_stop_minutes = 1,
                     last_activity_at = clock_timestamp() - make_interval(mins => 10),
                     state_checked_at = clock_timestamp() - make_interval(mins => 10)",
                &[],
            )
            .await
            .unwrap();
    };
    let state = || async {
        let client = w.h.db.connect().await;
        client
            .query_one("SELECT state FROM machines WHERE name = 'dev'", &[])
            .await
            .unwrap()
            .get::<_, String>(0)
    };
    let id = w.start("work", json!({})).await;
    // Once the command runs on the machine, the last activity is long ago.
    for _ in 0..250 {
        if !processes("^sleep 2.5").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !processes("^sleep 2.5").is_empty(),
        "the command is running"
    );
    backdate().await;
    assert!(
        w.h.app.control.idle_sweep().await.unwrap().is_empty(),
        "a tool call is running"
    );
    assert_eq!(state().await, "running");

    // Waiting for a person does not keep it awake.
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    backdate().await;
    assert_eq!(w.h.app.control.idle_sweep().await.unwrap().len(), 1);
    assert_eq!(state().await, "stopped");

    // The next machine call wakes it.
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "i2").await, "done");
    assert_eq!(state().await, "running");
}
