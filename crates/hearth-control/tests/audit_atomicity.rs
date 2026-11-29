//! Defect 4 of the 2026-10-20 conformance review: a database-only change and
//! its audit row commit together or not at all. Each case makes the audit
//! insert for one action fail, makes the change through its public entrypoint, and
//! checks the change did not happen. Real routes and PostgreSQL.
use crate::common;

use std::time::Duration;

use common::agent::{World, world};
use hearth_control::principal::Principal;
use hearth_control::service::HostEnrollment;
use serde_json::{Value, json};

/// Refuse successful audit rows for `action` until the returned guard is
/// lifted with [`allow`].
async fn refuse_audit(w: &World, action: &str) {
    let client = w.h.db.connect().await;
    client
        .batch_execute(&format!(
            "CREATE OR REPLACE FUNCTION refuse_audit() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'simulated audit failure'; END $$;
             CREATE TRIGGER refuse_audit BEFORE INSERT ON audit_events FOR EACH ROW
               WHEN (NEW.action = '{action}' AND NEW.outcome = 'ok')
               EXECUTE FUNCTION refuse_audit();"
        ))
        .await
        .unwrap();
}

async fn allow(w: &World) {
    let client = w.h.db.connect().await;
    client
        .batch_execute("DROP TRIGGER refuse_audit ON audit_events")
        .await
        .unwrap();
}

async fn one(w: &World, sql: &str) -> Value {
    let client = w.h.db.connect().await;
    let row = client
        .query_one(&format!("SELECT to_jsonb(x) FROM ({sql}) x"), &[])
        .await
        .unwrap();
    row.get(0)
}

async fn machine_owner(w: &World) -> Principal {
    common::user(
        one(w, "SELECT id FROM users WHERE email='alice@example.test'").await["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
    )
}

async fn grant_role(w: &World) -> Value {
    one(
        w,
        "SELECT coalesce((SELECT g.role FROM machine_grants g JOIN users u ON u.id = g.user_id
                           WHERE u.email = 'bob@example.test'), 'none') AS role",
    )
    .await
}

async fn member_role(w: &World, email: &str) -> Value {
    one(
        w,
        &format!(
            "SELECT coalesce((SELECT m.role FROM team_members m JOIN users u ON u.id = m.user_id
                               WHERE u.email = '{email}'), 'none') AS role"
        ),
    )
    .await
}

#[tokio::test]
async fn an_unaudited_change_never_commits() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let grant = "/api/v1/teams/acme/machines/dev/grants/bob@example.test";
    let members = "/api/v1/teams/acme/members";

    // Grant: bob stays a viewer.
    refuse_audit(&w, "machine.share").await;
    let (status, _) = w
        .call(&w.alice, "PUT", grant, Some(json!({"role": "editor"})))
        .await;
    assert!(status.is_server_error(), "grant reported {status}");
    assert_eq!(
        grant_role(&w).await["role"],
        "viewer",
        "grant committed unaudited"
    );
    // Revoke: bob keeps the grant.
    let (status, _) = w.call(&w.alice, "DELETE", grant, None).await;
    assert!(status.is_server_error(), "revoke reported {status}");
    assert_eq!(
        grant_role(&w).await["role"],
        "viewer",
        "revoke committed unaudited"
    );
    allow(&w).await;

    // Membership: role change and removal (by carol, a team admin).
    refuse_audit(&w, "team.members").await;
    let (status, _) = w
        .call(
            &w.carol,
            "PATCH",
            &format!("{members}/bob@example.test"),
            Some(json!({"role": "admin"})),
        )
        .await;
    assert!(status.is_server_error(), "role change reported {status}");
    assert_eq!(member_role(&w, "bob@example.test").await["role"], "member");
    let (status, _) = w
        .call(
            &w.carol,
            "DELETE",
            &format!("{members}/bob@example.test"),
            None,
        )
        .await;
    assert!(status.is_server_error(), "removal reported {status}");
    assert_eq!(member_role(&w, "bob@example.test").await["role"], "member");
    assert_eq!(
        grant_role(&w).await["role"],
        "viewer",
        "removal dropped grants unaudited"
    );
    allow(&w).await;

    // Configure: the idle limit is unchanged.
    let before = one(
        &w,
        "SELECT idle_stop_minutes FROM machines WHERE name = 'dev'",
    )
    .await;
    refuse_audit(&w, "machine.configure").await;
    let (status, _) = w
        .call(
            &w.alice,
            "PATCH",
            "/api/v1/teams/acme/machines/dev",
            Some(json!({"idle_stop_minutes": 7})),
        )
        .await;
    assert!(status.is_server_error(), "configure reported {status}");
    assert_eq!(
        one(
            &w,
            "SELECT idle_stop_minutes FROM machines WHERE name = 'dev'"
        )
        .await,
        before
    );
    allow(&w).await;

    // Team creation: neither the team nor its owner row exists.
    refuse_audit(&w, "team.create").await;
    let (status, _) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "ghost", "name": "Ghost"})),
        )
        .await;
    assert!(status.is_server_error(), "team creation reported {status}");
    assert_eq!(
        one(&w, "SELECT count(*) AS n FROM teams WHERE slug = 'ghost'").await["n"],
        0
    );
    allow(&w).await;

    // Certificates: the record is not kept without its audit row.
    let certificates = "SELECT count(*) AS n FROM ssh_certificates";
    let before = one(&w, certificates).await;
    refuse_audit(&w, "machine.ssh").await;
    let key = w.key.public_key().unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/ssh-cert",
            Some(json!({"public_key": key.trim()})),
        )
        .await;
    assert!(
        status.is_server_error() || status.is_client_error(),
        "certificate reported {status}"
    );
    assert_eq!(
        one(&w, certificates).await,
        before,
        "a certificate was recorded unaudited"
    );
    allow(&w).await;

    // Enrollment is a CLI/service entrypoint, not an HTTP route.
    let host = HostEnrollment {
        name: "ghost-host".into(),
        ssh_user: "root".into(),
        ssh_address: "127.0.0.1".into(),
        ssh_port: 22,
        ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests0123456789".into(),
        region: "local".into(),
        arch: "aarch64".into(),
    };
    refuse_audit(&w, "host.enroll").await;
    assert!(
        w.h.app
            .control
            .enroll_host(&Principal::LocalAdmin, &host)
            .await
            .is_err()
    );
    assert_eq!(
        one(
            &w,
            "SELECT count(*) AS n FROM hosts WHERE name = 'ghost-host'"
        )
        .await["n"],
        0,
        "host enrollment committed unaudited"
    );
    allow(&w).await;
    w.h.app
        .control
        .enroll_host(&Principal::LocalAdmin, &host)
        .await
        .unwrap();
    assert_eq!(
        one(
            &w,
            "SELECT count(*) AS n FROM audit_events WHERE action = 'host.enroll'
                  AND detail->>'name' = 'ghost-host' AND outcome = 'ok'"
        )
        .await["n"],
        1
    );

    // With the audit working again, every change goes through.
    let (status, body) = w
        .call(&w.alice, "PUT", grant, Some(json!({"role": "editor"})))
        .await;
    assert!(status.is_success(), "{body}");
    assert_eq!(grant_role(&w).await["role"], "editor");
}

#[tokio::test]
async fn a_host_observation_never_updates_the_cache_without_its_audit() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let cache = "SELECT * FROM machines WHERE name = 'dev'";
    let host_name = one(&w, cache).await["host_machine_name"]
        .as_str()
        .unwrap()
        .to_owned();
    for (operation, body) in [
        ("start", None),
        ("stop", None),
        ("resize", Some(json!({"vcpus": 1}))),
    ] {
        let before = one(&w, cache).await;
        let action = format!("machine.{operation}");
        let audits = format!(
            "SELECT count(*) AS n FROM audit_events WHERE action = '{action}' AND outcome = 'ok'"
        );
        let audited_before = one(&w, &audits).await;
        refuse_audit(&w, &action).await;
        w.h.app.control.rpc().clear();
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                &format!("/api/v1/teams/acme/machines/dev/{operation}"),
                body,
            )
            .await;
        assert!(status.is_server_error(), "{operation}: {status} {body}");
        assert_eq!(
            one(&w, cache).await,
            before,
            "{operation} changed the cache"
        );
        assert_eq!(one(&w, &audits).await, audited_before);
        assert_eq!(
            w.h.app.control.rpc().ops(),
            [operation],
            "no automatic replay"
        );
        // The host really performed the operation. Only the database observation
        // rolled back; this does not promise rollback of external effects.
        let observed =
            serde_json::to_value(w.h.app.control.rpc().host().show(&host_name).unwrap()).unwrap();
        if operation == "resize" {
            assert_eq!(observed["vcpus"], 1);
        } else {
            assert_eq!(
                observed["power"]["state"],
                if operation == "start" {
                    "running"
                } else {
                    "stopped"
                }
            );
        }
        allow(&w).await;
    }

    for (operation, uri, body) in [
        (
            "create",
            "/api/v1/teams/acme/machines",
            json!({"name": "new-create", "image": "ubuntu"}),
        ),
        (
            "clone",
            "/api/v1/teams/acme/machines/dev/clone",
            json!({"name": "new-clone"}),
        ),
    ] {
        let action = format!("machine.{operation}");
        refuse_audit(&w, &action).await;
        w.h.app.control.rpc().clear();
        let (status, response) = w.call(&w.alice, "POST", uri, Some(body)).await;
        assert!(status.is_server_error(), "{operation}: {status} {response}");
        assert_eq!(
            w.h.app.control.rpc().ops(),
            [operation],
            "no automatic replay"
        );
        let reserved = one(
            &w,
            &format!("SELECT * FROM machines WHERE name = 'new-{operation}'"),
        )
        .await;
        assert_eq!(
            reserved["state"], "creating",
            "keep the pre-RPC reservation"
        );
        assert!(reserved["state_checked_at"].is_null());
        assert!(reserved["guest_ip"].is_null());
        assert!(reserved["guest_host_key"].is_null());
        let host_name = reserved["host_machine_name"].as_str().unwrap();
        assert!(w.h.app.control.rpc().host().show(host_name).is_ok());
        allow(&w).await;
    }
}

#[tokio::test]
async fn implicit_wake_and_idle_stop_observations_require_their_audits() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let who = machine_owner(&w).await;
    let cache = "SELECT * FROM machines WHERE name = 'dev'";
    // The first refusal follows a real wake; the second follows a show of the
    // already-running host. Neither may publish its observation without audit.
    for (action, expected_ops) in [
        ("machine.start", vec!["show", "start"]),
        ("machine.ssh", vec!["show"]),
    ] {
        if action == "machine.ssh" {
            // The first refused audit also rolled back its account receipt.
            // Establish a committed receipt before testing the running path's
            // independent observation/audit atomicity.
            w.h.app
                .control
                .stop_machine(&who, "acme", "dev")
                .await
                .unwrap();
            w.h.app
                .control
                .start_machine(&who, "acme", "dev")
                .await
                .unwrap();
        }
        let before = one(&w, cache).await;
        refuse_audit(&w, action).await;
        w.h.app.control.rpc().clear();
        assert!(matches!(
            w.h.app.control.open_tunnel(&who, "acme", "dev").await,
            Err(hearth_control::Error::Internal(_))
        ));
        assert_eq!(one(&w, cache).await, before, "{action} changed the cache");
        assert_eq!(w.h.app.control.rpc().ops(), expected_ops);
        allow(&w).await;
    }
    // Make the running host eligible without waiting for failed-open leases to lapse.
    w.h.db
        .connect()
        .await
        .batch_execute(
            "UPDATE machines SET state = 'running', idle_stop_minutes = 1,
                 state_checked_at = clock_timestamp() - interval '1 hour',
                 last_activity_at = clock_timestamp() - interval '1 hour'
               WHERE name = 'dev';
             UPDATE machine_activity_leases
                SET expires_at = clock_timestamp() - interval '1 second'",
        )
        .await
        .unwrap();
    let before = one(&w, cache).await;
    refuse_audit(&w, "machine.stop").await;
    w.h.app.control.rpc().clear();
    assert!(w.h.app.control.idle_sweep().await.is_err());
    assert_eq!(one(&w, cache).await, before, "idle stop changed the cache");
    assert_eq!(w.h.app.control.rpc().ops(), ["stop"]);
    allow(&w).await;
}

#[tokio::test]
async fn guarded_wakes_and_rpc_failures_finish_with_a_bounded_pool() {
    for size in [1, 2] {
        let w = world(vec![], Duration::from_secs(30)).await;
        let who = machine_owner(&w).await;
        w.h.db.pool.resize(size);
        let control = &w.h.app.control;
        control.rpc().clear();
        let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                control.open_tunnel(&who, "acme", "dev"),
                control.open_tunnel(&who, "acme", "dev")
            )
        })
        .await
        .expect("concurrent wakes must not wait for a connection held by their own guard");
        assert_eq!(control.rpc().ops(), ["show", "start", "show"]);
        for result in [first, second] {
            match result {
                Ok(ticket) => ticket.close().await,
                Err(err) => panic!("wake with pool size {size} failed: {err}"),
            }
        }

        let host_name = one(
            &w,
            "SELECT host_machine_name FROM machines WHERE name = 'dev'",
        )
        .await["host_machine_name"]
            .as_str()
            .unwrap()
            .to_owned();
        for (phase, action, expected_ops) in [
            ("show", "machine.ssh", vec!["show", "show", "start"]),
            ("start", "machine.start", vec!["show", "start"]),
        ] {
            control.stop_machine(&who, "acme", "dev").await.unwrap();
            control.rpc().clear();
            if phase == "start" {
                // Answer the show with its real view, then fail only the start.
                let shown =
                    serde_json::to_value(control.rpc().host().show(&host_name).unwrap()).unwrap();
                control.rpc().reply_next(shown);
            }
            let failure = format!("wake-{phase}-fixture-failure");
            control.rpc().fail_next(&failure);
            let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    control.open_tunnel(&who, "acme", "dev"),
                    control.open_tunnel(&who, "acme", "dev")
                )
            })
            .await
            .expect("failed RPC audit must finish using the guard's own connection");
            let mut failures = 0;
            for result in [first, second] {
                match result {
                    Ok(ticket) => ticket.close().await,
                    Err(err) => {
                        assert!(
                            err == hearth_control::Error::Host(failure.clone())
                                || (phase == "start"
                                    && matches!(err, hearth_control::Error::Conflict(_))),
                            "{err}"
                        );
                        failures += 1;
                    }
                }
            }
            assert_eq!(
                failures,
                if phase == "start" { 2 } else { 1 },
                "an uncertain start also quarantines the second wake"
            );
            let mut ops = control.rpc().ops();
            // After an uncertain start, the other wake is refused by the
            // quarantine before it reaches the host, or (when it was
            // authorized first) after only reading it. The start is never
            // sent again.
            if phase == "start" && ops.last().map(String::as_str) == Some("show") {
                ops.pop();
            }
            assert_eq!(ops, expected_ops, "no automatic replay");
            assert_eq!(
                one(
                    &w,
                    &format!(
                        "SELECT count(*) AS n FROM audit_events WHERE action = '{action}'
                           AND outcome = 'failed' AND detail->>'error' = '{failure}'"
                    ),
                )
                .await["n"],
                1,
                "the RPC failure is durably audited"
            );
        }
    }
}

/// The concurrent wakes above leave to the scheduler whether the second one
/// is authorized before the first one's uncertain start quarantines the
/// machine. This fixes that order: the test holds the machine's lock while a
/// wake that is already authorized waits on it, then quarantines the machine.
#[tokio::test]
async fn a_wake_authorized_before_a_quarantine_never_sends_its_start() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let who = machine_owner(&w).await;
    let control = &w.h.app.control;
    // A first wake writes the accounts the quarantine then marks.
    control
        .open_tunnel(&who, "acme", "dev")
        .await
        .unwrap()
        .close()
        .await;
    control.stop_machine(&who, "acme", "dev").await.unwrap();
    let machine: uuid::Uuid = one(&w, "SELECT id FROM machines WHERE name = 'dev'").await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let key = hearth_control::service::machine_lock_key(machine);
    let held = w.h.db.connect().await;
    held.execute("SELECT pg_advisory_lock($1)", &[&key])
        .await
        .unwrap();
    control.rpc().clear();
    let (woken, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(control.open_tunnel(&who, "acme", "dev"), async {
            // Waiting on this lock means its authorization is behind it.
            let watcher = w.h.db.connect().await;
            loop {
                let waiting: bool = watcher
                    .query_one(
                        "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                          WHERE l.locktype = 'advisory' AND NOT l.granted AND d.datname = current_database())",
                        &[],
                    )
                    .await
                    .unwrap()
                    .get(0);
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            hearth_control::people::quarantine(&held, machine)
                .await
                .unwrap();
            held.execute("SELECT pg_advisory_unlock($1)", &[&key])
                .await
                .unwrap();
        })
    })
    .await
    .expect("the wake never waited on the machine's lock");
    assert!(
        matches!(woken, Err(hearth_control::Error::Conflict(_))),
        "{:?}",
        woken.map(|_| ())
    );
    assert_eq!(
        control.rpc().ops(),
        ["show"],
        "a wake authorized before the quarantine only reads the host: the start is never sent"
    );
}
