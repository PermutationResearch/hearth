//! The GitHub Actions runner's machines and storage in the control plane
//! (docs/plans/github-actions-runner.md). Real PostgreSQL; the host's replies are
//! given. The lifecycle itself is tested in `hearth-actions`.
mod common;

use common::World;
use hearth_actions::RequestId;
use hearth_actions::driver::Store;
use hearth_actions::ledger::{JobRow, JobState, Ledger};
use hearth_control::Error;
use hearth_control::ci::PgStore;
use hearth_control::principal::Principal;
use hearth_control::service::NewMachine;
use uuid::Uuid;

fn request(name: &str, image: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: image.into(),
        vcpus: 2,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

fn alice_id(w: &World) -> Uuid {
    match w.alice {
        Principal::User { id, .. } => id,
        _ => panic!("alice is a person"),
    }
}

fn job(request_id: i64) -> JobRow {
    JobRow {
        request: RequestId(request_id),
        owner: "acme".into(),
        repo: "app".into(),
        run: 77,
        state: JobState::Completed,
        result: Some("succeeded".into()),
        runner: Some("ci-hearth-1".into()),
        first_seen: 1_800_000_000,
        heard_at: 1_800_000_100,
        read_at: None,
        started_at: Some(1_800_000_010),
        finished_at: Some(1_800_000_100),
        taken_back: 0,
    }
}

fn store(w: &World) -> PgStore {
    PgStore {
        pool: w.db.pool.clone(),
        key: "https://github.com/acme/app#hearth".into(),
        team: "acme".into(),
        vcpus: 2,
        mem_mib: 2048,
    }
}

#[tokio::test]
async fn nobody_but_the_runner_may_use_a_ci_image() {
    let w = World::new().await;

    let refused = w
        .control
        .create_machine(&w.alice, "acme", &request("mine", "ci-ubuntu"))
        .await
        .unwrap_err();

    assert!(matches!(refused, Error::Denied(_)), "{refused:?}");
    assert!(
        w.control.rpc().calls().is_empty(),
        "the host was never asked"
    );
}

#[tokio::test]
async fn the_runner_only_makes_machines_that_get_the_ci_class() {
    let w = World::new().await;

    let refused = w
        .control
        .ci_reserve(
            alice_id(&w),
            "acme",
            &request("ci-hearth-1", "ubuntu"),
            None,
        )
        .await
        .unwrap_err();

    assert!(matches!(refused, Error::Invalid(_)), "{refused:?}");
}

#[tokio::test]
async fn the_ledger_comes_back_as_it_was_stored() {
    let w = World::new().await;
    let store = store(&w);
    assert_eq!(store.load().await.unwrap(), Ledger::default());

    let mut ledger = Ledger::default();
    ledger.runner_reserved("ci-hearth-1", 5);
    store.save(&ledger, &[]).await.unwrap();

    assert_eq!(store.load().await.unwrap(), ledger);
}

#[tokio::test]
async fn a_finished_job_has_one_usage_row_however_often_it_is_saved() {
    let w = World::new().await;
    let store = store(&w);

    store.save(&Ledger::default(), &[job(9)]).await.unwrap();
    store.save(&Ledger::default(), &[job(9)]).await.unwrap();

    let row =
        w.db.connect()
            .await
            .query_one(
                "SELECT count(*), max(vcpus),
                    extract(epoch FROM max(finished_at) - max(started_at))::bigint
               FROM ci_jobs WHERE request_id = 9",
                &[],
            )
            .await
            .unwrap();
    let (rows, vcpus, seconds): (i64, i32, i64) = (row.get(0), row.get(1), row.get(2));
    assert_eq!((rows, vcpus, seconds), (1, 2, 90));
}
