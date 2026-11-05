//! Observable behavior of the post-turn scanner and its weekly report.
mod common;

use common::TestDb;
use hearth_control::thread_triage::{scan_batch, weekly_report};
use serde_json::{Value, json};
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    thread: Uuid,
    machine: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDb::new().await;
        let client = db.connect().await;
        let (user, team, machine, thread) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        client
            .execute(
                "INSERT INTO users (id,oidc_issuer,oidc_subject) VALUES ($1,'test','triage')",
                &[&user],
            )
            .await
            .unwrap();
        client
            .execute(
                "INSERT INTO teams (id,slug,name) VALUES ($1,'acme','Acme')",
                &[&team],
            )
            .await
            .unwrap();
        client.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'t','model','d')", &[&thread,&team,&machine,&user]).await.unwrap();
        drop(client);
        Self {
            db,
            thread,
            machine,
        }
    }

    async fn event(&self, kind: &str, payload: Value, at: &str) -> i64 {
        let mut client = self.db.connect().await;
        let tx = client.transaction().await.unwrap();
        let machine_seq: i64 = tx.query_one("INSERT INTO machine_event_counters(machine_id,seq) VALUES ($1,1) ON CONFLICT (machine_id) DO UPDATE SET seq=machine_event_counters.seq+1 RETURNING seq", &[&self.machine]).await.unwrap().get(0);
        let seq: i64 = tx
            .query_one(
                "SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1",
                &[&self.thread],
            )
            .await
            .unwrap()
            .get(0);
        tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,at,actor_kind,kind,payload) VALUES ($1,$2,$3,$4,$5::text::timestamptz,'system',$6,$7)", &[&self.thread,&seq,&self.machine,&machine_seq,&at,&kind,&payload]).await.unwrap();
        tx.commit().await.unwrap();
        seq
    }

    async fn call(&self, id: &str, run: i64, reply: i64, position: i32, args: Value) {
        self.db.connect().await.execute("INSERT INTO thread_tool_calls(thread_id,call_id,run_seq,reply_seq,position,tool,arguments,class) VALUES ($1,$2,$3,$4,$5,'bash',$6,'inside')", &[&self.thread,&id,&run,&reply,&position,&args]).await.unwrap();
    }
}

const T: &str = "2026-10-28 12:00:00+00";

#[tokio::test]
async fn records_signals_and_counts_without_treating_recovery_as_success_or_failure() {
    let f = Fixture::new().await;
    let start = f.event("turn.started", json!({}), T).await;
    let reply = f.event("assistant.message", json!({}), T).await;
    f.call("a", start, reply, 0, json!({"cmd":"x"})).await;
    let result = f
        .event(
            "tool.result",
            json!({"call_id":"a","is_error":true,"state":"failed"}),
            T,
        )
        .await;
    let retry = f.event("assistant.message", json!({}), T).await;
    f.call("b", start, retry, 0, json!({"cmd":"x"})).await;
    f.event("verify.failed", json!({}), T).await;
    f.event("turn.completed", json!({}), T).await;
    let batch = scan_batch(&f.db.pool).await.unwrap();
    assert_eq!((batch.events, batch.terminals, batch.unpaired), (6, 1, 0));
    let report = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (
            report.eligible_turns,
            report.flagged_turns,
            report.flagged_threads
        ),
        (1, 1, 1)
    );
    assert_eq!(
        (
            report.tool_error,
            report.same_tool_retry,
            report.verify_failed
        ),
        (1, 1, 1)
    );
    assert!(!report.provisional);
    let client = f.db.connect().await;
    let row = client.query_one("SELECT evidence_seq,related_seq FROM thread_triage_flags WHERE signal='same_tool_retry'",&[]).await.unwrap();
    assert_eq!(
        (row.get::<_, i64>(0), row.get::<_, i64>(1)),
        (retry, result)
    );
    assert_eq!(scan_batch(&f.db.pool).await.unwrap().events, 0);
    assert_eq!(
        client
            .query_one("SELECT count(*) FROM thread_triage_flags", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        3
    );
    drop(client);
    f.db.drop_db().await;
}

#[tokio::test]
async fn clean_unpaired_and_incomplete_turns_are_counted_honestly() {
    let f = Fixture::new().await;
    f.event("turn.failed", json!({}), T).await;
    f.event("turn.started", json!({}), T).await;
    f.event("turn.completed", json!({}), T).await;
    f.event("turn.started", json!({}), T).await;
    f.event("turn.cancelled", json!({}), T).await;
    f.event("turn.started", json!({}), T).await;
    scan_batch(&f.db.pool).await.unwrap();
    let report = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (
            report.eligible_turns,
            report.unpaired,
            report.flagged_turns,
            report.turn_cancelled
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(report.turn_failed, 0);
    assert!(
        weekly_report(&f.db.pool, "acme", "2026-10-27")
            .await
            .is_err()
    );
    assert!(
        weekly_report(&f.db.pool, "unknown", "2026-10-26")
            .await
            .is_err()
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn parallel_calls_are_not_retries_and_redacted_evidence_is_excluded() {
    let f = Fixture::new().await;
    let start = f.event("turn.started", json!({}), T).await;
    let reply = f.event("assistant.message", json!({}), T).await;
    f.call("a", start, reply, 0, json!({"cmd":"x"})).await;
    f.call("b", start, reply, 1, json!({"cmd":"x"})).await;
    let error = f
        .event("tool.result", json!({"call_id":"a","is_error":true}), T)
        .await;
    f.event("turn.completed", json!({}), T).await;
    scan_batch(&f.db.pool).await.unwrap();
    let report = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!((report.tool_error, report.same_tool_retry), (1, 0));
    let c = f.db.connect().await;
    let profile = Uuid::new_v4();
    let run = Uuid::new_v4();
    c.execute("INSERT INTO thread_event_redactions(thread_id,seq,ordinal,profile_id,run_id,from_sha256,to_sha256,findings) VALUES ($1,$2,1,$3,$4,decode(repeat('00',32),'hex'),decode(repeat('11',32),'hex'),'{}')", &[&f.thread,&error,&profile,&run]).await.unwrap();
    let report = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (
            report.tool_error,
            report.flagged_threads,
            report.stale_flags
        ),
        (0, 0, 1)
    );
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn scanner_failure_rolls_back_checkpoint_and_observations() {
    let f = Fixture::new().await;
    f.event("turn.started", json!({}), T).await;
    f.event("turn.failed", json!({}), T).await;
    let c = f.db.connect().await;
    c.batch_execute("CREATE FUNCTION fail_triage_test() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected'; END $$; CREATE TRIGGER fail_triage BEFORE INSERT ON thread_triage_flags FOR EACH ROW EXECUTE FUNCTION fail_triage_test();").await.unwrap();
    assert!(scan_batch(&f.db.pool).await.is_err());
    assert_eq!(
        c.query_one("SELECT count(*) FROM thread_triage_scans", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        0
    );
    assert_eq!(
        c.query_one("SELECT count(*) FROM thread_triage_checkpoints", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        0
    );
    c.batch_execute("DROP TRIGGER fail_triage ON thread_triage_flags")
        .await
        .unwrap();
    scan_batch(&f.db.pool).await.unwrap();
    assert_eq!(
        weekly_report(&f.db.pool, "acme", "2026-10-26")
            .await
            .unwrap()
            .turn_failed,
        1
    );
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn weekly_boundaries_and_backlog_use_event_time() {
    let f = Fixture::new().await;
    f.event("turn.started", json!({}), "2026-10-25 23:59:58+00")
        .await;
    f.event("turn.failed", json!({}), "2026-10-25 23:59:59+00")
        .await;
    f.event("turn.started", json!({}), "2026-10-26 00:00:00+00")
        .await;
    f.event("turn.stopped", json!({}), "2026-11-01 23:59:59+00")
        .await;
    f.event("turn.started", json!({}), "2026-11-01 23:59:59+00")
        .await;
    f.event("turn.completed", json!({}), "2026-11-02 00:00:00+00")
        .await;
    let before = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert!(before.provisional);
    scan_batch(&f.db.pool).await.unwrap();
    let week = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (week.eligible_turns, week.turn_stopped, week.turn_failed),
        (1, 1, 0)
    );
    assert!(!week.provisional);
    assert_eq!(
        weekly_report(&f.db.pool, "acme", "2026-11-02")
            .await
            .unwrap()
            .eligible_turns,
        1
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn concurrent_scanners_are_idempotent_and_do_not_wait_for_thread_lock() {
    let f = Fixture::new().await;
    f.event("turn.started", json!({}), T).await;
    f.event("turn.failed", json!({}), T).await;
    let mut locked = f.db.connect().await;
    let tx = locked.transaction().await.unwrap();
    tx.query_one(
        "SELECT id FROM threads WHERE id=$1 FOR UPDATE",
        &[&f.thread],
    )
    .await
    .unwrap();
    tx.query_one(
        "SELECT machine_id FROM machine_event_counters WHERE machine_id=$1 FOR UPDATE",
        &[&f.machine],
    )
    .await
    .unwrap();
    let work = async {
        let (a, b) = tokio::join!(scan_batch(&f.db.pool), scan_batch(&f.db.pool));
        (a.unwrap(), b.unwrap())
    };
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(5), work)
        .await
        .expect("scanner should not need the thread lock");
    assert_eq!(a.terminals + b.terminals, 1);
    let c = f.db.connect().await;
    assert_eq!(
        c.query_one("SELECT count(*) FROM thread_triage_flags", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        1
    );
    tx.rollback().await.unwrap();
    drop(c);
    drop(locked);
    f.db.drop_db().await;
}

#[tokio::test]
async fn migration_upgrades_once_and_guards_observations() {
    use hearth_control::db::{MIGRATIONS, migrate};
    let before = MIGRATIONS
        .iter()
        .position(|m| m.name == "thread_triage")
        .unwrap();
    let db = TestDb::with_migrations(&MIGRATIONS[..before]).await;
    let mut c = db.connect().await;
    assert_eq!(
        migrate(&mut c).await.unwrap(),
        MIGRATIONS[before..]
            .iter()
            .map(|migration| migration.version)
            .collect::<Vec<_>>()
    );
    assert!(migrate(&mut c).await.unwrap().is_empty());
    assert!(c.execute("INSERT INTO thread_triage_scans(thread_id,terminal_seq,turn_seq,detector_version,status) VALUES ($1,1,1,1,'scanned')", &[&Uuid::new_v4()]).await.is_err());
    let checks: i64 = c.query_one("SELECT count(*) FROM pg_trigger WHERE tgrelid IN ('thread_triage_scans'::regclass,'thread_triage_flags'::regclass) AND NOT tgisinternal AND tgname LIKE '%append_only'", &[]).await.unwrap().get(0);
    assert_eq!(checks, 2);
    drop(c);
    db.drop_db().await;
}

#[tokio::test]
async fn changed_arguments_are_not_retries_and_new_events_are_scanned() {
    let f = Fixture::new().await;
    let start = f.event("turn.started", json!({}), T).await;
    let first = f.event("assistant.message", json!({}), T).await;
    f.call("a", start, first, 0, json!({"cmd":"one"})).await;
    f.event("tool.result", json!({"call_id":"a","is_error":false}), T)
        .await;
    let next = f.event("assistant.message", json!({}), T).await;
    f.call("b", start, next, 0, json!({"cmd":"two"})).await;
    f.event("turn.completed", json!({}), T).await;
    scan_batch(&f.db.pool).await.unwrap();
    assert_eq!(
        weekly_report(&f.db.pool, "acme", "2026-10-26")
            .await
            .unwrap()
            .same_tool_retry,
        0
    );
    f.event("turn.started", json!({}), T).await;
    f.event("turn.failed", json!({}), T).await;
    assert!(
        weekly_report(&f.db.pool, "acme", "2026-10-26")
            .await
            .unwrap()
            .provisional
    );
    scan_batch(&f.db.pool).await.unwrap();
    let r = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (
            r.eligible_turns,
            r.flagged_turns,
            r.flagged_threads,
            r.turn_failed
        ),
        (2, 1, 1, 1)
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn start_in_a_previous_batch_remains_visible_to_terminal_scan() {
    let f = Fixture::new().await;
    f.event("turn.started", json!({}), T).await;
    for _ in 0..499 {
        f.event("assistant.message", json!({}), T).await;
    }
    f.event("turn.failed", json!({}), T).await;
    let first = scan_batch(&f.db.pool).await.unwrap();
    assert_eq!((first.events, first.terminals), (500, 0));
    let second = scan_batch(&f.db.pool).await.unwrap();
    assert_eq!(
        (second.events, second.terminals, second.unpaired),
        (1, 1, 0)
    );
    assert_eq!(
        weekly_report(&f.db.pool, "acme", "2026-10-26")
            .await
            .unwrap()
            .turn_failed,
        1
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn reports_only_the_requested_team_and_observations_are_immutable() {
    let f = Fixture::new().await;
    f.event("turn.started", json!({}), T).await;
    f.event("turn.failed", json!({}), T).await;
    let mut c = f.db.connect().await;
    let other_team = Uuid::new_v4();
    let other_thread = Uuid::new_v4();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES ($1,'other','Other')",
        &[&other_team],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) SELECT $1,$2,machine_id,started_by,'other','model','d' FROM threads WHERE id=$3",&[&other_thread,&other_team,&f.thread]).await.unwrap();
    let tx = c.transaction().await.unwrap();
    for (seq, kind) in [(1_i64, "turn.started"), (2_i64, "turn.cancelled")] {
        let mseq: i64 = tx
            .query_one(
                "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                &[&f.machine],
            )
            .await
            .unwrap()
            .get(0);
        tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,at,actor_kind,kind) VALUES($1,$2,$3,$4,'2026-10-28 12:00:00+00','system',$5)",&[&other_thread,&seq,&f.machine,&mseq,&kind]).await.unwrap();
    }
    tx.commit().await.unwrap();
    scan_batch(&f.db.pool).await.unwrap();
    let a = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    let b = weekly_report(&f.db.pool, "other", "2026-10-26")
        .await
        .unwrap();
    assert_eq!(
        (
            a.turn_failed,
            a.turn_cancelled,
            b.turn_failed,
            b.turn_cancelled
        ),
        (1, 0, 0, 1)
    );
    let app = f.db.pool.get().await.unwrap();
    assert!(
        app.execute("UPDATE thread_triage_scans SET status='unpaired'", &[])
            .await
            .is_err()
    );
    assert!(
        app.execute("DELETE FROM thread_triage_flags", &[])
            .await
            .is_err()
    );
    assert!(c.execute("INSERT INTO thread_triage_flags(thread_id,terminal_seq,detector_version,signal,evidence_seq) VALUES ($1,2,1,'invented',2)",&[&f.thread]).await.is_err());
    drop(app);
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn idle_machine_does_not_delay_a_machine_with_backlog() {
    let f = Fixture::new().await;
    let idle = Uuid::new_v4();
    let c = f.db.connect().await;
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES ($1,1)",
        &[&idle],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_triage_checkpoints(machine_id,machine_seq,last_polled_at) VALUES ($1,1,'2000-01-01')", &[&idle]).await.unwrap();
    f.event("turn.started", json!({}), T).await;
    f.event("turn.failed", json!({}), T).await;
    let batch = scan_batch(&f.db.pool).await.unwrap();
    assert_eq!((batch.events, batch.terminals), (2, 1));
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_real_turn_finishes_while_triage_is_unavailable_and_is_scanned_later() {
    use axum::http::StatusCode;
    use common::harness::Harness;
    use hearth_control::models::{ModelConfig, ModelKind, Models};
    use hearth_control::threads::Threads;
    use hearth_testmodel::{Reply, ScriptedModel};
    use std::time::Duration;

    let model = ScriptedModel::start(vec![Reply::error(400, "scripted model failure")])
        .await
        .unwrap();
    let config = ModelConfig {
        name: "chat".into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: model.base_url(),
        model: "chat-v1".into(),
        key_file: None,
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_write_usd_per_mtok: 0.0,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 10,
        prompt_cache: None,
        edit_format: None,
    };
    let h = Harness::with_threads(move |pool| {
        Threads::new(
            pool,
            Models::from_config(&[config], Some("chat"), None).unwrap(),
            Duration::from_secs(30),
        )
    })
    .await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let auth = |token: &str| format!("Bearer {token}");
    let (status, body, _) = h
        .send(
            "POST",
            "/api/v1/teams",
            &[("authorization", &auth(&admin))],
            Some(json!({"slug":"acme","name":"Acme"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body, _) = h
        .send(
            "POST",
            "/api/v1/teams/acme/members",
            &[("authorization", &auth(&admin))],
            Some(json!({"email":"alice@example.test","role":"member"})),
        )
        .await;
    assert!(status.is_success(), "{status}: {body}");
    let (status, body, _) = h
        .send(
            "POST",
            "/api/v1/teams/acme/machines",
            &[("authorization", &auth(&alice))],
            Some(json!({"name":"dev","image":"ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let c = h.db.connect().await;
    c.batch_execute("CREATE FUNCTION fail_triage_test() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected'; END $$; CREATE TRIGGER fail_triage BEFORE INSERT ON thread_triage_flags FOR EACH ROW EXECUTE FUNCTION fail_triage_test();").await.unwrap();
    let (status, thread, _) = h
        .send(
            "POST",
            "/api/v1/teams/acme/machines/dev/threads",
            &[("authorization", &auth(&alice))],
            Some(json!({"message":"test task","mode":"auto"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    h.app.threads.idle_for_tests().await;
    let id = thread["id"].as_str().unwrap();
    let failed:bool=c.query_one("SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=$1::text::uuid AND kind='turn.failed')",&[&id]).await.unwrap().get(0);
    assert!(failed, "model failure should have ended the real turn");
    assert!(scan_batch(&h.db.pool).await.is_err());
    c.batch_execute("DROP TRIGGER fail_triage ON thread_triage_flags")
        .await
        .unwrap();
    assert_eq!(scan_batch(&h.db.pool).await.unwrap().terminals, 1);
    let flagged:bool=c.query_one("SELECT EXISTS (SELECT 1 FROM thread_triage_flags WHERE thread_id=$1::text::uuid AND signal='turn_failed')",&[&id]).await.unwrap().get(0);
    assert!(flagged, "the completed journal should be scanned later");
    drop(c);
    let Harness {
        db,
        app,
        router,
        keys,
    } = h;
    drop(router);
    drop(app);
    drop(keys);
    drop(model);
    db.drop_db().await;
}

async fn redaction_profile(f: &Fixture) -> Uuid {
    use hearth_control::principal::Principal;
    use hearth_control::redaction::{
        profiles,
        rules::{RuleSet, install},
    };
    let mut c = f.db.connect().await;
    install(&mut c, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let profile = profiles::create_default(&mut c, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut c, &Principal::LocalAdmin, profile.id)
        .await
        .unwrap();
    profile.id
}

async fn redact_call_arguments(f: &Fixture, profile: Uuid, call_id: &str) {
    let c = f.db.connect().await;
    let digest:Vec<u8>=c.query_one("SELECT sha256(convert_to(jsonb_build_object('arguments', arguments)::text,'UTF8')) FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2",&[&f.thread,&call_id]).await.unwrap().get(0);
    let key = json!({"thread_id":f.thread,"call_id":call_id});
    let content = json!({"arguments":{"cmd":"redacted"}});
    let run = Uuid::new_v4();
    let outcome: String = c
        .query_one(
            "SELECT redact_stored('thread_tool_calls',$1,$2,$3,$4,$5,'{}')",
            &[&key, &digest, &content, &profile, &run],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(outcome, "applied");
}

#[tokio::test]
async fn arguments_redaction_before_scanning_does_not_invent_a_retry() {
    let f = Fixture::new().await;
    let start = f.event("turn.started", json!({}), T).await;
    let first = f.event("assistant.message", json!({}), T).await;
    f.call("a", start, first, 0, json!({"cmd":"private-one"}))
        .await;
    f.event("tool.result", json!({"call_id":"a","is_error":false}), T)
        .await;
    let second = f.event("assistant.message", json!({}), T).await;
    f.call("b", start, second, 0, json!({"cmd":"private-two"}))
        .await;
    f.event("turn.completed", json!({}), T).await;
    let profile = redaction_profile(&f).await;
    redact_call_arguments(&f, profile, "a").await;
    redact_call_arguments(&f, profile, "b").await;
    scan_batch(&f.db.pool).await.unwrap();
    let count: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT count(*) FROM thread_triage_flags WHERE signal='same_tool_retry'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        count, 0,
        "matching replacement text must not manufacture a retry"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn arguments_redaction_after_scanning_suppresses_the_retry_in_reports() {
    let f = Fixture::new().await;
    let start = f.event("turn.started", json!({}), T).await;
    let first = f.event("assistant.message", json!({}), T).await;
    f.call("a", start, first, 0, json!({"cmd":"private"})).await;
    f.event("tool.result", json!({"call_id":"a","is_error":false}), T)
        .await;
    let second = f.event("assistant.message", json!({}), T).await;
    f.call("b", start, second, 0, json!({"cmd":"private"}))
        .await;
    f.event("turn.completed", json!({}), T).await;
    scan_batch(&f.db.pool).await.unwrap();
    assert_eq!(
        weekly_report(&f.db.pool, "acme", "2026-10-26")
            .await
            .unwrap()
            .same_tool_retry,
        1
    );
    let profile = redaction_profile(&f).await;
    redact_call_arguments(&f, profile, "a").await;
    let report = weekly_report(&f.db.pool, "acme", "2026-10-26")
        .await
        .unwrap();
    assert_eq!((report.same_tool_retry, report.stale_flags), (0, 1));
    f.db.drop_db().await;
}
