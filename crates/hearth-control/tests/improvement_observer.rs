//! Fail-closed public Fleet keep-rate observation boundaries.
use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::World;
use hearth_control::fleet::integration::CommandResult;
use hearth_control::threads::{BoundFleetCommand, FleetTools};
use hearth_control::{Error, Result, models::Models, threads::Threads};
use serde_json::{Value, json};
use uuid::Uuid;

/// Insert a Fleet publication with the same binding shape that the normal
/// integration pipeline persists. No guest or transport is started.
async fn publication(w: &World, age_days: i32) -> Uuid {
    let c = w.db.connect().await;
    let host: Uuid = c
        .query_one("SELECT id FROM hosts LIMIT 1", &[])
        .await
        .unwrap()
        .get(0);
    let machine = Uuid::new_v4();
    let person = w.dave.user_id().unwrap();
    let coordinator = Uuid::new_v4();
    let worker = Uuid::new_v4();
    let run = Uuid::new_v4();
    let item = Uuid::new_v4();
    let integration = Uuid::new_v4();
    let repo = Uuid::new_v4();
    let base = "a".repeat(40);
    let proposal = "b".repeat(40);
    let candidate = "c".repeat(40);
    let manifest = "d".repeat(64);
    let bundle = "e".repeat(64);
    c.execute("INSERT INTO machines (id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES ($1,$2,$3,$4,$5,'ubuntu',2,1024,'stopped')", &[&machine,&w.team.id,&format!("m{}", &machine.simple().to_string()[..8]),&host,&format!("m-{}", &machine.simple().to_string()[..12])]).await.unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'coordinator','model','profile')", &[&coordinator,&w.team.id,&machine,&person]).await.unwrap();
    c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,parent_thread_id,depth,title,model,profile_digest) VALUES ($1,$2,$3,$4,$5,1,'worker','model','profile')", &[&worker,&w.team.id,&machine,&person,&coordinator]).await.unwrap();
    let task: i64 = c.query_one("INSERT INTO machine_tasks (machine_id,team_id,title,created_by_user) VALUES ($1,$2,'task',$3) RETURNING id", &[&machine,&w.team.id,&person]).await.unwrap().get(0);
    c.execute("INSERT INTO fleet_runs (id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) VALUES ($1,$2,$3,$4,$5,'/repo','refs/heads/main','[\"true\"]'::jsonb,1,1,60)", &[&run,&coordinator,&w.team.id,&machine,&person]).await.unwrap();
    c.execute(
        "INSERT INTO fleet_items (id,run_id,task_id,paths) VALUES ($1,$2,$3,ARRAY['*'])",
        &[&item, &run, &task],
    )
    .await
    .unwrap();
    let receipt =
        json!({"attempt":worker,"epoch":1,"manifest_sha256":manifest,"bundle_sha256":bundle});
    c.execute("INSERT INTO fleet_attempts (id,item_id,epoch,holder,worker_thread,lease_expires_at,state,base_head,proposal_head,receipt) VALUES ($1,$2,1,$3,$1,now(),'integrated',$4,$5,$6)", &[&worker,&item,&Uuid::new_v4(),&base,&proposal,&receipt]).await.unwrap();
    c.execute(
        "UPDATE fleet_items SET active_attempt=$2,state='integrated' WHERE id=$1",
        &[&item, &worker],
    )
    .await
    .unwrap();
    let verification = json!({"status":0,"candidate":{"commit":candidate,"parent":base,"proposal":{"head":proposal,"base":base,"attempt":worker,"epoch":1},"manifest_sha256":manifest,"bundle_sha256":bundle}});
    c.execute("INSERT INTO fleet_integrations (id,attempt_id,operation_id,generation,expected_head,candidate_head,state,verification,published_at) VALUES ($1,$2,$3,1,$4,$5,'published',$6,clock_timestamp()-make_interval(days => $7))", &[&integration,&worker,&Uuid::new_v4(),&base,&candidate,&verification,&age_days]).await.unwrap();
    c.execute("INSERT INTO improvement_repositories(id,team_id,repo_key,default_ref,created_by,fleet_run_id) VALUES($1,$2,'repo','refs/heads/main',$3,$4)", &[&repo,&w.team.id,&person,&run]).await.unwrap();
    c.execute(
        "UPDATE threads SET repo_id=$2 WHERE id=$1",
        &[&worker, &repo],
    )
    .await
    .unwrap();
    drop(c);
    integration
}

#[tokio::test]
async fn observation_requires_a_team_admin() {
    let w = World::new().await;
    let threads = Threads::new(
        w.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    );
    let err = threads
        .observe_fleet_keep_rate(&w.control, &w.alice, "acme", Uuid::new_v4())
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Denied(_)),
        "member must be denied: {err:?}"
    );
    drop(threads);
    w.db.drop_db().await;
}

#[tokio::test]
async fn observation_rejects_unknown_and_not_yet_seven_day_publications() {
    let w = World::new().await;
    let threads = Threads::new(
        w.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    );
    let too_early = publication(&w, 6).await;
    for integration in [Uuid::new_v4(), too_early] {
        let err = threads
            .observe_fleet_keep_rate(&w.control, &w.dave, "acme", integration)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::NotFound(_)),
            "a publication younger than seven days must not be observable: {err:?}"
        );
    }
    drop(threads);
    w.db.drop_db().await;
}

#[tokio::test]
async fn eligible_publication_fails_closed_without_fleet_project_policy() {
    let w = World::new().await;
    let threads = Threads::new(
        w.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    );
    let integration = publication(&w, 8).await;
    let err = threads
        .observe_fleet_keep_rate(&w.control, &w.dave, "acme", integration)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Conflict(ref s) if s == "Fleet project policy is unavailable"),
        "must fail at policy: {err:?}"
    );
    let c = w.db.connect().await;
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE kind='improvement.keep_rate'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        n, 0,
        "unobserved data must not be journaled as a measurement"
    );
    drop(c);
    drop(threads);
    w.db.drop_db().await;
}

#[tokio::test]
async fn observation_http_requires_admin_and_hides_unknown_integrations() {
    let w = common::agent::world(vec![], Duration::from_secs(30)).await;
    let path = format!(
        "/api/v1/teams/acme/improvement/integrations/{}/keep-rate",
        Uuid::new_v4()
    );
    let (member_status, _) = w.call(&w.alice, "POST", &path, None).await;
    let (admin_status, _) = w.call(&w.carol, "POST", &path, None).await;
    assert_eq!(member_status, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(admin_status, axum::http::StatusCode::NOT_FOUND);
}

/// Allows observation of the one configured checkout, `/repo`.
struct AllowedProject;

#[async_trait::async_trait]
impl FleetTools for AllowedProject {
    async fn command_for(&self, _: Uuid) -> Result<Option<BoundFleetCommand>> {
        Ok(None)
    }
    fn authorize_observation(&self, _: Uuid, path: &str) -> Result<()> {
        if path == "/repo" {
            Ok(())
        } else {
            Err(Error::Denied("project".into()))
        }
    }
}

fn threads_with_project(w: &World) -> Threads {
    Threads::new(
        w.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    )
    .with_fleet_tools(Arc::new(AllowedProject))
}

/// A helper reply for `request`, with `origin` as the commit it claims to
/// have measured.
fn reply(request: &[u8], origin: Option<&str>) -> Result<CommandResult> {
    let request: Value = serde_json::from_slice(request).unwrap();
    let origin = origin.map_or(request["proposal"].clone(), |o| json!(o));
    let response = json!({"status":"available","origin_commit":origin,"observed_head":"d".repeat(40),
        "kept":2,"eligible_lines":3,"method":"git-blame-rename-v1"});
    Ok(CommandResult {
        status: Some(0),
        stdout: serde_json::to_vec(&response).unwrap(),
        stderr: Vec::new(),
    })
}

#[tokio::test]
async fn mocked_transport_records_one_reported_measurement() {
    let w = World::new().await;
    let integration = publication(&w, 8).await;
    let threads = threads_with_project(&w);
    let calls = Arc::new(AtomicUsize::new(0));
    let execute = |_: Uuid, _: String, request: Vec<u8>| {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            reply(&request, None)
        }
    };
    let first = threads
        .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, execute)
        .await
        .unwrap();
    let second = threads
        .observe_fleet_keep_rate_with(&w.control, &w.dave, "acme", integration, execute)
        .await
        .unwrap();
    assert_eq!(
        first.seq, second.seq,
        "a repeat must return the recorded event"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a repeat must not re-measure"
    );
    let c = w.db.connect().await;
    let row = c
        .query_one(
            "SELECT repo_id,kept,eligible_lines,thread_id FROM improvement_signal_observations WHERE signal_kind='improvement.keep_rate'",
            &[],
        )
        .await
        .unwrap();
    let repo: Uuid = row.get(0);
    assert_eq!(row.get::<_, i64>(1), 2);
    assert_eq!(row.get::<_, i64>(2), 3);
    let worker: Uuid = row.get(3);
    let row = c
        .query_one(
            "SELECT count(*) FILTER (WHERE kind='improvement.keep_rate.source'),count(*) FILTER (WHERE kind='improvement.keep_rate') FROM thread_events WHERE thread_id=$1",
            &[&worker],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i64>(0), 1);
    assert_eq!(row.get::<_, i64>(1), 1);
    assert_eq!(
        c.query_one(
            "SELECT count(*) FROM improvement_signal_keys WHERE thread_id=$1",
            &[&worker]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1
    );
    let week: String = c
        .query_one(
            "SELECT to_char(date_trunc('week',clock_timestamp() AT TIME ZONE 'UTC'),'YYYY-MM-DD') || 'T00:00:00Z'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let report = w
        .control
        .weekly_report(&w.dave, "acme", repo, &week)
        .await
        .unwrap();
    assert_eq!(report["keep_rate"][0]["observations"], 1, "{report}");
    assert_eq!(report["keep_rate"][0]["kept_lines"], 2, "{report}");
    assert_eq!(report["keep_rate"][0]["eligible_lines"], 3, "{report}");
    drop(c);
    drop(threads);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_helper_reply_for_another_commit_is_not_recorded() {
    let w = World::new().await;
    let integration = publication(&w, 8).await;
    let threads = threads_with_project(&w);
    let err =
        threads
            .observe_fleet_keep_rate_with(
                &w.control,
                &w.dave,
                "acme",
                integration,
                |_: Uuid, _: String, request: Vec<u8>| async move {
                    reply(&request, Some(&"e".repeat(40)))
                },
            )
            .await
            .expect_err("helper result for another commit was recorded");
    assert!(matches!(err, Error::Host(_)), "{err:?}");
    let c = w.db.connect().await;
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE kind LIKE 'improvement.keep_rate%'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0, "an unbound observation must leave no journal event");
    drop(c);
    drop(threads);
    w.db.drop_db().await;
}
