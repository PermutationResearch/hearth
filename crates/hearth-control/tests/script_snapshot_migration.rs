//! Upgrade coverage for snapshot publication reservations.
mod common;

#[tokio::test]
async fn activating_fence_waits_for_an_inflight_old_writer() {
    use serde_json::json;
    use uuid::Uuid;
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (person, team, host, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')", &[&host]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host]).await.unwrap();
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,'test','chat','fixture')", &[&thread, &team, &machine, &person]).await.unwrap();
    let mut writer = db.connect().await;
    let tx = writer.transaction().await.unwrap();
    tx.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    let hash = "c".repeat(64);
    let payload = json!({"host":host,"sha256":hash,"store_key":hash});
    tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,1,$2,1,'system','script.snapshot.published',$3)", &[&thread, &machine, &payload]).await.unwrap();
    let activator = db.connect().await;
    let pid: i32 = activator
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let task = tokio::spawn(async move {
        activator
            .query_one("SELECT activate_script_snapshot_fence()", &[])
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let waiting: bool = client.query_one("SELECT coalesce((SELECT wait_event_type='Lock' FROM pg_stat_activity WHERE pid=$1),false)", &[&pid]).await.unwrap().get(0);
            if waiting { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("activation must wait for the old writer to commit");
    tx.commit().await.unwrap();
    task.await.unwrap().unwrap();
    assert!(client.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,2,$2,2,'system','script.snapshot.published',$3)", &[&thread, &machine, &payload]).await.is_err());
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_references WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn concurrent_snapshot_writer_is_included_in_reference_backfill() {
    use hearth_control::db::{MIGRATIONS, migrate_with};
    use serde_json::json;
    use uuid::Uuid;
    let boundary = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 99)
        .unwrap();
    let db = common::TestDb::with_migrations(&MIGRATIONS[..boundary]).await;
    let client = db.connect().await;
    let (person, team, host, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')", &[&host]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host]).await.unwrap();
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,'test','chat','fixture')", &[&thread, &team, &machine, &person]).await.unwrap();
    let mut writer = db.connect().await;
    let tx = writer.transaction().await.unwrap();
    tx.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    let hash = "c".repeat(64);
    let payload = json!({"host":host,"sha256":hash,"store_key":hash});
    tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,1,$2,1,'system','script.snapshot.published',$3)", &[&thread, &machine, &payload]).await.unwrap();
    let mut upgrader = db.connect().await;
    let pid: i32 = upgrader
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let task = tokio::spawn(async move { migrate_with(&mut upgrader, MIGRATIONS).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let waiting: bool = client.query_one("SELECT coalesce((SELECT wait_event_type='Lock' FROM pg_stat_activity WHERE pid=$1),false)", &[&pid]).await.unwrap().get(0);
            if waiting { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("migration should wait for the in-flight writer");
    tx.commit().await.unwrap();
    assert_eq!(task.await.unwrap().unwrap(), vec![99, 100, 101, 102]);
    let row = client.query_opt("SELECT host,sha256,uncertain FROM script_snapshot_references WHERE thread_id=$1 AND seq=1", &[&thread]).await.unwrap().expect("the concurrent snapshot must be indexed");
    assert_eq!(
        row.get::<_, Option<String>>(0).as_deref(),
        Some(host.to_string().as_str())
    );
    assert_eq!(
        row.get::<_, Option<String>>(1).as_deref(),
        Some(hash.as_str())
    );
    assert!(!row.get::<_, bool>(2));
}

#[tokio::test]
async fn reference_backfill_preserves_known_and_marks_redacted_snapshots_uncertain() {
    use hearth_control::db::{MIGRATIONS, migrate_with};
    use serde_json::json;
    use uuid::Uuid;
    let boundary = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 99)
        .unwrap();
    let db = common::TestDb::with_migrations(&MIGRATIONS[..boundary]).await;
    let mut client = db.connect().await;
    let (person, team, host, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')", &[&host]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host]).await.unwrap();
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,'test','chat','fixture')", &[&thread, &team, &machine, &person]).await.unwrap();
    let first = "a".repeat(64);
    let second = "b".repeat(64);
    for (seq, digest) in [(1_i64, &first), (2, &second)] {
        let payload = json!({"host":host,"sha256":digest,"store_key":digest});
        if seq == 1 {
            client
                .execute(
                    "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
                    &[&machine],
                )
                .await
                .unwrap();
        } else {
            client
                .execute(
                    "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
                    &[&machine],
                )
                .await
                .unwrap();
        }
        client.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,$2,$3,$2,'system','script.snapshot.published',$4)", &[&thread, &seq, &machine, &payload]).await.unwrap();
    }
    let redacted = json!({"host":host,"sha256":"[REDACTED]","store_key":"[REDACTED]"});
    let outcome: String = client.query_one("SELECT redact_thread_event($1,2,(SELECT sha256(convert_to(payload::text,'UTF8')) FROM thread_events WHERE thread_id=$1 AND seq=2),$2,$3,$4,'{}'::jsonb)", &[&thread, &redacted, &Uuid::new_v4(), &Uuid::new_v4()]).await.unwrap().get(0);
    assert_eq!(outcome, "applied");
    assert_eq!(
        migrate_with(&mut client, MIGRATIONS).await.unwrap(),
        vec![99, 100, 101, 102]
    );
    let rows = client.query("SELECT host,sha256,uncertain FROM script_snapshot_references WHERE thread_id=$1 ORDER BY seq", &[&thread]).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].get::<_, Option<String>>(0).as_deref(),
        Some(host.to_string().as_str())
    );
    assert_eq!(
        rows[0].get::<_, Option<String>>(1).as_deref(),
        Some(first.as_str())
    );
    assert!(!rows[0].get::<_, bool>(2));
    assert!(rows[1].get::<_, bool>(2));
    assert!(
        client
            .query_one(
                "SELECT reserve_script_snapshot_deletion($1,$2)",
                &[&host, &first]
            )
            .await
            .is_err(),
        "collection must require the rollout fence"
    );
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    assert!(
        client
            .query_one(
                "SELECT reserve_script_snapshot_deletion($1,$2)",
                &[&host, &first]
            )
            .await
            .is_err(),
        "an uncertain historical reference must stop collection globally"
    );
    assert!(
        client
            .execute(
                "DELETE FROM script_snapshot_references WHERE thread_id=$1",
                &[&thread]
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn upgrade_adds_reservations_without_changing_existing_history() {
    use hearth_control::db::{MIGRATIONS, migrate_with};
    let boundary = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 98)
        .unwrap();
    let db = common::TestDb::with_migrations(&MIGRATIONS[..boundary]).await;
    let mut client = db.connect().await;
    let id = uuid::Uuid::new_v4();
    client.execute("INSERT INTO history_search_passages (thread_id,seq,kind,at,start_char,text,original,normalized) VALUES ($1,1,'fixture',clock_timestamp(),1,'prior evidence',to_tsvector('simple','prior evidence'),to_tsvector('simple','prior evidence'))", &[&id]).await.unwrap();
    let before: Option<String> = client
        .query_one(
            "SELECT to_regclass('public.script_snapshot_publications')::text",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(before, None);
    assert_eq!(
        migrate_with(&mut client, MIGRATIONS).await.unwrap(),
        vec![98, 99, 100, 101, 102]
    );
    let after: Option<String> = client
        .query_one(
            "SELECT to_regclass('public.script_snapshot_publications')::text",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(after.as_deref(), Some("script_snapshot_publications"));
    let passage: String = client
        .query_one(
            "SELECT text FROM history_search_passages WHERE thread_id=$1 AND seq=1",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(passage, "prior evidence");
}
