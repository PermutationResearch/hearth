use crate::common;

use common::{FakeRpc, World};
use hearth_control::db;
use hearth_control::service::{Control, NewMachine};
use hearth_control::tasks::NewTask;
use std::time::Duration;
use uuid::Uuid;

fn new_task(title: &str) -> NewTask<'_> {
    NewTask {
        title,
        detail: "",
        blocked_by: &[],
        parent: None,
    }
}

async fn setup() -> (World, Uuid, i64, i64) {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(
            &w.alice,
            "acme",
            &NewMachine {
                name: "dev".into(),
                image: "ubuntu".into(),
                vcpus: 1,
                mem_mib: 256,
                disk_gib: None,
                region: None,
            },
        )
        .await
        .unwrap();
    let release = w
        .control
        .add_task(&w.alice, "acme", "dev", new_task("claimed"))
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let client = w.db.connect().await;
    let thread = Uuid::new_v4();
    let user = w.alice.user_id().unwrap();
    client.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'claim','fixture','fixture')", &[&thread, &w.team.id, &machine.id, &user]).await.unwrap();
    client
        .execute(
            "UPDATE machine_tasks SET claimed_by=$2, claimed_at=clock_timestamp() WHERE id=$1",
            &[&release, &thread],
        )
        .await
        .unwrap();
    let papercut: i64 = client.query_one("INSERT INTO papercuts (team_id,kind,category,summary,fingerprint) VALUES ($1,'fixture','other','fixture','fixture') RETURNING id", &[&w.team.id]).await.unwrap().get(0);
    drop(client);
    (w, machine.id, release, papercut)
}

#[tokio::test]
async fn task_and_papercut_changes_work_with_one_connection() {
    let (w, _, release, papercut) = setup().await;
    let pool = db::pool(&w.db.url, 1).unwrap();
    let control = Control::new(pool.clone(), FakeRpc::new());
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        control.add_task(&w.alice, "acme", "dev", new_task("close me")),
    )
    .await;
    let id = result
        .expect("adding a task cannot wait for another connection")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        control.close_task(&w.alice, "acme", "dev", id, "done", "verified"),
    )
    .await
    .expect("close cannot wait for another connection")
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        control.release_task(&w.alice, "acme", "dev", release),
    )
    .await
    .expect("release cannot wait for another connection")
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        control.resolve_papercut(&w.dave, "acme", papercut, "fixed"),
    )
    .await
    .expect("resolve cannot wait for another connection")
    .unwrap();
    drop(control);
    pool.close();
    w.db.drop_db().await;
}

#[tokio::test]
async fn audit_failure_rolls_back_task_and_papercut_changes() {
    let (w, _, release, papercut) = setup().await;
    let task = w
        .control
        .add_task(&w.alice, "acme", "dev", new_task("stay open"))
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let client = w.db.connect().await;
    client.batch_execute("CREATE FUNCTION reject_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_task_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action IN ('task.add','task.close','task.release','papercut.resolve')) EXECUTE FUNCTION reject_task_audit();").await.unwrap();
    assert!(
        w.control
            .add_task(&w.alice, "acme", "dev", new_task("should roll back"))
            .await
            .is_err()
    );
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM machine_tasks WHERE title='should roll back'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0, "task creation must roll back with its audit");
    assert!(
        w.control
            .close_task(&w.alice, "acme", "dev", task, "done", "verified")
            .await
            .is_err()
    );
    let status: String = client
        .query_one("SELECT status FROM machine_tasks WHERE id=$1", &[&task])
        .await
        .unwrap()
        .get(0);
    assert_eq!(status, "open");
    assert!(
        w.control
            .release_task(&w.alice, "acme", "dev", release)
            .await
            .is_err()
    );
    let claimed: bool = client
        .query_one(
            "SELECT claimed_by IS NOT NULL FROM machine_tasks WHERE id=$1",
            &[&release],
        )
        .await
        .unwrap()
        .get(0);
    assert!(claimed);
    assert!(
        w.control
            .resolve_papercut(&w.dave, "acme", papercut, "fixed")
            .await
            .is_err()
    );
    let resolved: bool = client
        .query_one(
            "SELECT resolved_at IS NOT NULL FROM papercuts WHERE id=$1",
            &[&papercut],
        )
        .await
        .unwrap()
        .get(0);
    assert!(!resolved);
    drop(client);
    w.db.drop_db().await;
}
