//! Public anchor checks and real HTTP review lifecycle against the restricted serving role.
use crate::common;

use axum::http::StatusCode;
use hearth_control::review::{Anchor, NewComment, Side, anchors};
use serde_json::{Value, json};
use uuid::Uuid;

fn payload(diff: &str) -> Value {
    json!({"repo":true,"diff":diff,"truncated":false})
}
fn anchor(source: &Value, path: &str, side: Side, line: u32, quote: &str) -> Anchor {
    Anchor {
        snapshot_seq: 1,
        snapshot_sha256: anchors::source_sha256(source).unwrap(),
        path: path.into(),
        side,
        line_start: line,
        line_end: line,
        quote: quote.into(),
    }
}
const DIFF: &str = "diff --git a/src/main.rs b/src/main.rs\nindex 1111111..2222222 100644\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,3 @@\n keep\n-old\n+new\n end\n@@ -10 +10 @@\n-last\n+final\n";

#[test]
fn core_ordinary_hunks_validate_both_sides_and_context() {
    let source = payload(DIFF);
    for (side, line, quote) in [
        (Side::After, 2, "new"),
        (Side::Before, 2, "old"),
        (Side::Before, 1, "keep"),
        (Side::After, 10, "final"),
    ] {
        anchors::validate_anchor(&source, &anchor(&source, "src/main.rs", side, line, quote))
            .unwrap();
    }
    let mut multi = anchor(&source, "src/main.rs", Side::After, 1, "keep\nnew\nend");
    multi.line_end = 3;
    anchors::validate_anchor(&source, &multi).unwrap();
}
#[test]
fn core_forged_quote_hash_path_side_and_missing_coordinates_are_refused() {
    let source = payload(DIFF);
    let valid = anchor(&source, "src/main.rs", Side::After, 2, "new");
    let mut quote = valid.clone();
    quote.quote = "not captured".into();
    assert!(
        anchors::validate_anchor(&source, &quote).is_err(),
        "a forged quote must never become anchored feedback"
    );
    let mut hash = valid.clone();
    hash.snapshot_sha256 = "0".repeat(64);
    assert!(
        anchors::validate_anchor(&source, &hash).is_err(),
        "a forged source hash must be refused"
    );
    let mut path = valid.clone();
    path.path = "src/other.rs".into();
    assert!(
        anchors::validate_anchor(&source, &path).is_err(),
        "coordinates from a different path must be refused"
    );
    let mut side = valid.clone();
    side.side = Side::Before;
    assert!(
        anchors::validate_anchor(&source, &side).is_err(),
        "an after quote must not be placed on the before side"
    );
    let mut missing = valid;
    missing.line_start = 8;
    missing.line_end = 8;
    assert!(
        anchors::validate_anchor(&source, &missing).is_err(),
        "uncaptured context is unavailable"
    );
}
#[test]
fn core_current_payload_redaction_invalidates_the_original_hash_and_quote() {
    let original = payload(DIFF);
    let old = anchor(&original, "src/main.rs", Side::After, 2, "new");
    let visible = payload(&DIFF.replace("+new\n", "+[redacted]\n"));
    assert!(
        anchors::validate_anchor(&visible, &old).is_err(),
        "original journal hash must not authorize old content after redaction"
    );
    let mut updated = old;
    updated.snapshot_sha256 = anchors::source_sha256(&visible).unwrap();
    assert!(
        anchors::validate_anchor(&visible, &updated).is_err(),
        "current hash alone cannot authorize a historical quote"
    );
    updated.quote = "[redacted]".into();
    anchors::validate_anchor(&visible, &updated).unwrap();
}
#[test]
fn core_additions_deletions_and_unplaceable_formats_are_explicit() {
    let diff = "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+added\ndiff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-deleted\n";
    let source = payload(diff);
    anchors::validate_anchor(
        &source,
        &anchor(&source, "new.txt", Side::After, 1, "added"),
    )
    .unwrap();
    anchors::validate_anchor(
        &source,
        &anchor(&source, "gone.txt", Side::Before, 1, "deleted"),
    )
    .unwrap();
    assert!(
        anchors::validate_anchor(
            &source,
            &anchor(&source, "new.txt", Side::Before, 1, "added")
        )
        .is_err()
    );
    for diff in [
        "diff --git a/a b/a\nBinary files a/a and b/a differ\n",
        "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n-one\n+two\n",
        "diff --git \"a/a\" \"b/a\"\n--- \"a/a\"\n+++ \"b/a\"\n@@ -1 +1 @@\n-one\n+two\n",
    ] {
        let source = payload(diff);
        assert!(
            anchors::validate_anchor(&source, &anchor(&source, "a", Side::After, 1, "two"))
                .is_err(),
            "unsupported/partial diff: {diff}"
        );
    }
}
#[test]
fn core_real_git_ordinary_hunks_use_file_coordinates() {
    let dir = common::TempDir::new();
    let git = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Review Test",
                "-c",
                "user.email=review@example.test",
            ])
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    let original = (1..=100).map(|n| format!("line {n}\n")).collect::<String>();
    std::fs::write(dir.0.join("ordinary.txt"), &original).unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "base"]);
    std::fs::write(
        dir.0.join("ordinary.txt"),
        original
            .replace("line 3\n", "changed 3\n")
            .replace("line 95\n", "changed 95\n"),
    )
    .unwrap();
    let source = payload(&git(&["diff", "--no-ext-diff", "--no-textconv", "HEAD"]));
    for (side, line, quote) in [
        (Side::After, 3, "changed 3"),
        (Side::Before, 3, "line 3"),
        (Side::After, 95, "changed 95"),
        (Side::Before, 96, "line 96"),
    ] {
        anchors::validate_anchor(&source, &anchor(&source, "ordinary.txt", side, line, quote))
            .unwrap();
    }
}

struct Fixture {
    h: common::harness::Harness,
    http: reqwest::Client,
    pool: deadpool_postgres::Pool,
    runtime: std::sync::Arc<hearth_control::http::App<common::FakeRpc, common::idp::FakeIdp>>,
    base: String,
    server: tokio::task::JoinHandle<()>,
    stop: tokio::sync::oneshot::Sender<()>,
    alice: String,
    bob: String,
    carol: String,
    thread: Uuid,
    machine: Uuid,
    team: Uuid,
    author: Uuid,
}
impl Fixture {
    async fn new() -> Self {
        hearth_control::tls::install_provider();
        let h = common::harness::Harness::new().await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        let bob = h.login("bob").await;
        let carol = h.login("carol").await;
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&admin),
                Some(json!({"slug":"acme","name":"Acme"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let team = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        for (email, role) in [
            ("alice@example.test", "member"),
            ("bob@example.test", "member"),
            ("carol@example.test", "admin"),
        ] {
            let (status, body, _) = h
                .call(
                    "POST",
                    "/api/v1/teams/acme/members",
                    Some(&admin),
                    Some(json!({"email":email,"role":role})),
                )
                .await;
            assert!(status.is_success(), "{body}");
        }
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&alice),
                Some(json!({"name":"dev","image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let machine = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        let author: Uuid =
            h.db.connect()
                .await
                .query_one("SELECT id FROM users WHERE email='alice@example.test'", &[])
                .await
                .unwrap()
                .get(0);
        let thread = Uuid::new_v4();
        h.db.connect().await.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Review thread','unused','fixture','/work')",&[&thread,&team,&machine,&author]).await.unwrap();
        // Bootstrap uses the owner; serving and store assertions use the restricted runtime role.
        let pool = hearth_control::db::pool_as(&h.db.url, 8, Some("hearth_app")).unwrap();
        let runtime_user: String = pool
            .get()
            .await
            .unwrap()
            .query_one("SELECT current_user", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            runtime_user, "hearth_app",
            "HTTP application pool must use the restricted role"
        );
        let ca = hearth_control::sshca::SshCa::ensure(&h.keys.0.join("user_ca")).unwrap();
        let runtime = std::sync::Arc::new(hearth_control::http::App {
            control: hearth_control::service::Control::new(pool.clone(), common::FakeRpc::new())
                .with_ssh_ca(ca),
            auth: hearth_control::auth::Auth::new(
                pool.clone(),
                common::idp::FakeIdp::new(),
                common::idp::ISSUER,
                vec![hearth_control::config::AdminRef {
                    subject: "root-admin".into(),
                }],
                12,
            ),
            web: hearth_control::http::Web::from_public_url(
                common::harness::ORIGIN,
                hearth_control::console::Console::Embedded,
            )
            .unwrap(),
            threads: hearth_control::threads::Threads::new(
                pool.clone(),
                hearth_control::models::Models::default(),
                std::time::Duration::from_secs(30),
            ),
        });
        let access: std::sync::Arc<dyn hearth_control::threads::MachineAccess> = runtime.clone();
        runtime.threads.attach(std::sync::Arc::downgrade(&access));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let router = hearth_control::http::router(runtime.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap()
        });
        Self {
            h,
            http: reqwest::Client::new(),
            pool,
            runtime,
            base,
            server,
            stop,
            alice,
            bob,
            carol,
            thread,
            machine,
            team,
            author,
        }
    }
    async fn call(
        &self,
        token: &str,
        method: &str,
        suffix: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = self
            .http
            .request(method.parse().unwrap(), format!("{}{suffix}", self.base))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, body)
    }
    fn route(&self, suffix: &str) -> String {
        format!("/api/v1/threads/{}/review{suffix}", self.thread)
    }
    /// Sharing a machine needs a recent browser sign-in, so this goes through
    /// `Harness::call` with Alice's browser session, as the setup above does.
    async fn grant(&self, role: &str) {
        let (status, body, _) = self
            .h
            .call(
                "PUT",
                "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
                Some(&self.alice),
                Some(json!({"role":role})),
            )
            .await;
        assert!(status.is_success(), "{body}");
    }
    async fn snapshot(&self, source: Value) -> i64 {
        let mut client = self.h.db.connect().await;
        let tx = client.transaction().await.unwrap();
        tx.query_one(
            "SELECT id FROM threads WHERE id=$1 FOR UPDATE",
            &[&self.thread],
        )
        .await
        .unwrap();
        let machine_seq:i64=tx.query_one("INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1) ON CONFLICT(machine_id) DO UPDATE SET seq=machine_event_counters.seq+1 RETURNING seq",&[&self.machine]).await.unwrap().get(0);
        let seq=tx.query_one("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','changes.snapshot',$4) RETURNING seq",&[&self.thread,&self.machine,&machine_seq,&source]).await.unwrap().get(0);
        tx.commit().await.unwrap();
        seq
    }
    async fn comment(&self, seq: i64, source: &Value) -> Value {
        let mut a = anchor(source, "src/main.rs", Side::After, 2, "new");
        a.snapshot_seq = seq;
        serde_json::to_value(NewComment {
            id: Uuid::new_v4(),
            anchor: a,
            body: "Please adjust this line".into(),
            task_id: None,
        })
        .unwrap()
    }
    async fn finish(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap();
        drop(self.http);
        drop(self.runtime);
        drop(self.pool);
        drop(self.h.app);
        self.h.db.drop_db().await;
    }
}

#[tokio::test]
async fn journal_retry_permissions_and_context_have_no_dispatch_side_effect() {
    let f = Fixture::new().await;
    f.grant("viewer").await;
    let source = payload(DIFF);
    let seq = f.snapshot(source.clone()).await;
    let new = f.comment(seq, &source).await;
    let (status, body) = f.call(&f.bob, "GET", &f.route(""), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["source"]["sha256"],
        anchors::source_sha256(&source).unwrap()
    );
    let (status, body) = f
        .call(&f.bob, "POST", &f.route("/comments"), Some(new.clone()))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, created) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(new.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (_, retry) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(new.clone()))
        .await;
    assert_eq!(
        created, retry,
        "stable ID retries return the original comment"
    );
    let mut changed = new.clone();
    changed["body"] = json!("Different");
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(changed))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let selected = json!({"ids":[new["id"]]});
    let count_before: f64 =
        f.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*)::float8 FROM thread_events WHERE thread_id=$1",
                &[&f.thread],
            )
            .await
            .unwrap()
            .get(0);
    f.runtime.control.rpc().clear();
    let (status, context) = f
        .call(
            &f.alice,
            "POST",
            &f.route("/context"),
            Some(selected.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{context}");
    let text = context["text"].as_str().unwrap();
    assert!(
        text.contains("Please adjust") && text.contains(&anchors::source_sha256(&source).unwrap()),
        "{text}"
    );
    assert!(
        f.runtime.control.rpc().calls().is_empty(),
        "context must not access a machine"
    );
    let after: f64 =
        f.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*)::float8 FROM thread_events WHERE thread_id=$1",
                &[&f.thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(count_before, after, "context must not journal or send");
    let calls: i64 =
        f.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM model_calls", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(calls, 0, "review endpoints must not call a model");
    let resolve = f.route(&format!(
        "/comments/{}/resolve",
        new["id"].as_str().unwrap()
    ));
    let (status, body) = f
        .call(&f.carol, "POST", &resolve, Some(json!({"resolved":true})))
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an unrelated editor cannot resolve: {body}"
    );
    let (status, body) = f
        .call(&f.alice, "POST", &resolve, Some(json!({"resolved":true})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "resolved");
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/context"), Some(selected))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    f.grant("editor").await;
    let authored = f.comment(seq, &source).await;
    let (status, body) = f
        .call(
            &f.bob,
            "POST",
            &f.route("/comments"),
            Some(authored.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    f.grant("viewer").await;
    let resolve = f.route(&format!(
        "/comments/{}/resolve",
        authored["id"].as_str().unwrap()
    ));
    let (status, body) = f
        .call(&f.bob, "POST", &resolve, Some(json!({"resolved":true})))
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "current editor permission is required even for authors: {body}"
    );
    let (status, body) = f
        .call(&f.bob, "POST", &f.route("/comments"), Some(authored))
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "retry rechecks current access: {body}"
    );
    let (status, body) = f
        .call(&f.alice, "POST", &resolve, Some(json!({"resolved":true})))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "thread starter resolves another author's comment: {body}"
    );
    f.finish().await;
}

#[tokio::test]
async fn redacted_sources_are_withheld_and_task_links_stay_scoped() {
    let f = Fixture::new().await;
    let source = payload(DIFF);
    let seq = f.snapshot(source.clone()).await;
    let scope = hearth_control::tasks::Scope {
        machine: f.machine,
        team: f.team,
    };
    let mut client = f.pool.get().await.unwrap();
    let tx = client.transaction().await.unwrap();
    let task = hearth_control::tasks::add(
        &tx,
        scope,
        hearth_control::tasks::Actor::Person(f.author),
        hearth_control::tasks::NewTask {
            title: "fix review",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(client);
    let mut new = f.comment(seq, &source).await;
    new["task_id"] = json!(task);
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(new.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let client = f.pool.get().await.unwrap();
    let links = hearth_control::review::task_review_links(&*client, scope, task)
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["path"], "src/main.rs");
    assert_eq!(links[0]["status"], "open");
    drop(client);
    let foreign = Uuid::new_v4();
    let mut client = f.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    let other = hearth_control::tasks::add(
        &tx,
        hearth_control::tasks::Scope {
            machine: foreign,
            team: f.team,
        },
        hearth_control::tasks::Actor::Person(f.author),
        hearth_control::tasks::NewTask {
            title: "foreign task",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(client);
    let mut cross = f.comment(seq, &source).await;
    cross["task_id"] = json!(other);
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(cross))
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "foreign task must not link: {body}"
    );
    // A fabricated machine/team pairing is not accepted just because tasks::show finds the machine.
    let client = f.h.db.connect().await;
    let other_team: Uuid = client
        .query_one(
            "INSERT INTO teams(id,slug,name) VALUES($1,'other','Other') RETURNING id",
            &[&Uuid::new_v4()],
        )
        .await
        .unwrap()
        .get(0);
    let mut client = f.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    let wrong_team = hearth_control::tasks::add(
        &tx,
        hearth_control::tasks::Scope {
            machine: f.machine,
            team: other_team,
        },
        hearth_control::tasks::Actor::Person(f.author),
        hearth_control::tasks::NewTask {
            title: "wrong team",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(client);
    let mut cross = f.comment(seq, &source).await;
    cross["task_id"] = json!(wrong_team);
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(cross))
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "same machine, different team must not link: {body}"
    );
    let newer = f.snapshot(source.clone()).await;
    assert!(newer > seq);
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(new.clone()))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "retry remains stable after another source: {body}"
    );
    assert_eq!(body["placement"], "stale");
    let stale = f.comment(seq, &source).await;
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(stale))
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "new stale anchors fail: {body}"
    );
    let selected = json!({"ids":[new["id"]]});
    let (status, body) = f
        .call(
            &f.alice,
            "POST",
            &f.route("/context"),
            Some(selected.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let fresh = f.comment(newer, &source).await;
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(fresh.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let selected_fresh = json!({"ids":[fresh["id"]]});
    let (status, body) = f
        .call(
            &f.alice,
            "POST",
            &f.route("/context"),
            Some(selected_fresh.clone()),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "current source was placeable before redaction: {body}"
    );
    let client = f.pool.get().await.unwrap();
    let redacted = payload(&DIFF.replace("+new\n", "+[redacted]\n"));
    for redacted_seq in [seq, newer] {
        let applied:String=client.query_one("SELECT redact_thread_event($1,$2,(SELECT sha256(convert_to(payload::text,'UTF8')) FROM thread_events WHERE thread_id=$1 AND seq=$2),$3,$4,$5,'{}'::jsonb)",&[&f.thread,&redacted_seq,&redacted,&Uuid::new_v4(),&Uuid::new_v4()]).await.unwrap().get(0);
        assert_eq!(applied, "applied");
    }
    let links = hearth_control::review::task_review_links(&*client, scope, task)
        .await
        .unwrap();
    assert!(
        links[0]["path"].is_null(),
        "redacted source must not expose its old path: {links:?}"
    );
    assert_eq!(links[0]["placement"], "unavailable");
    let state = hearth_control::tasks::show(&*client, scope, task)
        .await
        .unwrap();
    assert_eq!(
        state["status"], "open",
        "review status must not change task state"
    );
    assert_eq!(
        state["events"].as_array().unwrap().len(),
        1,
        "review adds no task events"
    );
    drop(client);
    let (status, body) = f
        .call(
            &f.alice,
            "GET",
            &f.route(&format!("?source_seq={seq}")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["source"]["sha256"],
        anchors::source_sha256(&redacted).unwrap()
    );
    assert!(
        body["comments"][0]["anchor"].is_null() && body["comments"][0]["body"].is_null(),
        "old source text must be withheld: {body}"
    );
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/context"), Some(selected))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/context"), Some(selected_fresh))
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "redaction of latest source prevents drafting its historical quote: {body}"
    );
    f.finish().await;
}

#[tokio::test]
async fn recent_review_windows_and_draft_limits_are_explicit() {
    let f = Fixture::new().await;
    let source = payload(DIFF);
    let seq = f.snapshot(source.clone()).await;
    let scope = hearth_control::tasks::Scope {
        machine: f.machine,
        team: f.team,
    };
    let mut client = f.pool.get().await.unwrap();
    let tx = client.transaction().await.unwrap();
    let task = hearth_control::tasks::add(
        &tx,
        scope,
        hearth_control::tasks::Actor::Person(f.author),
        hearth_control::tasks::NewTask {
            title: "review window",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(client);
    let mut ids = Vec::new();
    for index in 0..101 {
        let mut new = f.comment(seq, &source).await;
        new["task_id"] = json!(task);
        new["body"] = json!(format!("Review note {index}"));
        ids.push(new["id"].clone());
        let (status, body) = f
            .call(&f.alice, "POST", &f.route("/comments"), Some(new))
            .await;
        assert_eq!(status, StatusCode::OK, "comment {index}: {body}");
    }
    let (status, body) = f.call(&f.alice, "GET", &f.route(""), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["comments"].as_array().unwrap().len(), 100);
    assert_eq!(body["truncated"], true);
    assert_eq!(
        body["comments"][0]["body"], "Review note 100",
        "latest comments come first"
    );
    let client = f.pool.get().await.unwrap();
    let links = hearth_control::review::task_review_links(&*client, scope, task)
        .await
        .unwrap();
    assert_eq!(links.len(), 100);
    assert!(links.iter().all(|link| link["window"] == "recent"
        && link["limit"] == 100
        && link["truncated"] == true));
    drop(client);
    let (status, body) = f
        .call(
            &f.alice,
            "POST",
            &f.route("/context"),
            Some(json!({"ids":&ids[..21]})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "oversized drafts fail explicitly: {body}"
    );
    let mut exactly_limit = f.comment(seq, &source).await;
    exactly_limit["body"] = json!("é".repeat(1000));
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(exactly_limit))
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "1,000 Unicode characters are allowed even when larger than 1,000 bytes: {body}"
    );
    let mut too_long = f.comment(seq, &source).await;
    too_long["body"] = json!("é".repeat(1001));
    let (status, body) = f
        .call(&f.alice, "POST", &f.route("/comments"), Some(too_long))
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "body limit counts characters: {body}"
    );
    f.finish().await;
}
