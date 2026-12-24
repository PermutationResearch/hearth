//! People's accounts on machines (slice 3 piece 1, K-D1 B): who gets one,
//! what a start sends the host, privilege quarantine, locking, and certificates that name
//! one person on one machine.

use crate::common;

use common::{FakeRpc, TempDir, World, insert_user, user, user_key};
use hearth_control::Error;
use hearth_control::authz::{MachineRole, TeamRole};
use hearth_control::people;
use hearth_control::principal::Principal;
use hearth_control::service::{Control, NewMachine};
use serde_json::Value;
use uuid::Uuid;

fn dev(name: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

/// The `accounts` of the last `start` the host was sent.
fn last_start_accounts(control: &Control<FakeRpc>) -> Vec<Value> {
    control
        .rpc()
        .calls()
        .into_iter()
        .rev()
        .find(|c| c["op"] == "start")
        .and_then(|c| c["accounts"].as_array().cloned())
        .expect("a start with accounts was sent")
}

fn names(accounts: &[Value]) -> Vec<String> {
    accounts
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_string())
        .collect()
}

/// A viewer, eve, on top of the world: alice (member), bob (member), dave
/// (team admin), carol (not in the team).
async fn with_viewer(w: &World) -> (Uuid, Principal) {
    let eve = insert_user(&w.db.pool, "eve@test").await;
    w.control
        .add_member(&Principal::LocalAdmin, "acme", eve, TeamRole::Member)
        .await
        .unwrap();
    (eve, user(eve))
}

async fn restart(w: &World, who: &Principal) {
    w.control.stop_machine(who, "acme", "dev").await.unwrap();
    w.control.start_machine(who, "acme", "dev").await.unwrap();
}

#[tokio::test]
async fn a_start_sends_an_account_for_everyone_who_can_connect_and_no_one_else() {
    let w = World::new().await;
    let (eve, _) = with_viewer(&w).await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", eve, MachineRole::Viewer)
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();

    let accounts = last_start_accounts(&w.control);
    // Only explicit owner/editor grants, not viewers or ungranted admins.
    assert_eq!(names(&accounts), vec!["alice", "bob"]);
    let uids: Vec<i64> = accounts
        .iter()
        .map(|a| a["uid"].as_i64().unwrap())
        .collect();
    assert!(uids.iter().all(|u| (2000..=59_999).contains(u)), "{uids:?}");
    let mut distinct = uids.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 2, "{uids:?}");
    assert!(
        accounts.iter().all(|a| a.get("sudo").is_none()),
        "there is no serialized privilege grant, including for the owner: {accounts:?}"
    );

    // The same people keep the same uids on the next start.
    restart(&w, &w.alice).await;
    let again: Vec<i64> = last_start_accounts(&w.control)
        .iter()
        .map(|a| a["uid"].as_i64().unwrap())
        .collect();
    assert_eq!(again, uids);
}

#[tokio::test]
async fn admin_and_team_owner_accounts_require_an_explicit_execution_grant() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let person = w.dave.user_id().unwrap();
    let client = w.db.pool.get().await.unwrap();
    for role in ["admin", "owner"] {
        client
            .execute(
                "UPDATE team_members SET role=$3 WHERE team_id=$1 AND user_id=$2",
                &[&w.team.id, &person, &role],
            )
            .await
            .unwrap();
        for grant in [
            None,
            Some(MachineRole::Viewer),
            Some(MachineRole::Editor),
            Some(MachineRole::Owner),
            None,
        ] {
            match grant {
                Some(grant) => w
                    .control
                    .grant(&w.alice, "acme", "dev", person, grant)
                    .await
                    .unwrap(),
                None => w
                    .control
                    .revoke(&w.alice, "acme", "dev", person)
                    .await
                    .unwrap(),
            }
            let accounts = people::for_start(&*client, w.team.id, machine.id, false)
                .await
                .unwrap();
            let eligible = matches!(grant, Some(MachineRole::Editor | MachineRole::Owner));
            assert_eq!(accounts.iter().any(|(id, _)| *id == person), eligible);
            let active: Vec<_> = accounts.iter().map(|(id, _)| *id).collect();
            people::written(&*client, machine.id, &active)
                .await
                .unwrap();
            assert_eq!(
                people::has_live_account(&*client, machine.id, person)
                    .await
                    .unwrap(),
                eligible
            );
        }
    }
}

async fn quarantined_world() -> (World, Uuid) {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let client = w.db.connect().await;
    let disk = w.control.rpc().disk(&machine.host_machine_name);
    std::fs::create_dir_all(disk.join("etc/sudoers.d")).unwrap();
    std::fs::write(
        disk.join("etc/sudoers.d/hearth"),
        "bob ALL=(ALL) NOPASSWD: ALL\n",
    )
    .unwrap();
    let mut groups = std::fs::read_to_string(disk.join("etc/group")).unwrap();
    groups.push_str("legacy-admin:x:1999:alice,bob\n");
    std::fs::write(disk.join("etc/group"), groups).unwrap();
    client.execute(
        "UPDATE machine_accounts SET reprovision_required=true, last_written_at=NULL, locked_at=clock_timestamp()
          WHERE machine_id=$1 AND user_id=$2", &[&machine.id, &w.bob_id],
    ).await.unwrap();
    (w, machine.id)
}

async fn still_quarantined(w: &World, machine: Uuid) {
    let client = w.db.connect().await;
    let flag: bool = client
        .query_one(
            "SELECT reprovision_required FROM machine_accounts WHERE machine_id=$1 AND user_id=$2",
            &[&machine, &w.bob_id],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        flag,
        "only a committed, qualified owner action may release quarantine"
    );
    assert!(
        !people::has_live_account(
            &*w.db.pool.get().await.unwrap(),
            machine,
            w.alice.user_id().unwrap()
        )
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn quarantine_blocks_all_people_even_on_a_running_guest_until_explicit_owner_reprovision() {
    let (w, machine) = quarantined_world().await;
    w.db.pool.resize(1);
    let tmp = TempDir::new();
    let key = user_key(&tmp, "key");
    w.control.rpc().clear();
    for person in [&w.alice, &w.bob] {
        assert!(matches!(
            w.control
                .issue_ssh_certificate(person, "acme", "dev", &key)
                .await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            w.control.open_tunnel(person, "acme", "dev").await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            w.control.start_machine(person, "acme", "dev").await,
            Err(Error::Conflict(_))
        ));
    }
    assert!(
        w.control.rpc().calls().is_empty(),
        "quarantine denies before touching the host"
    );
    assert!(matches!(
        w.control
            .reprovision_accounts(&w.alice, "acme", "dev")
            .await,
        Err(Error::Conflict(_))
    ));
    still_quarantined(&w, machine).await;
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert!(
        w.control
            .start_machine(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    assert!(
        w.control
            .open_tunnel(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    let stopped_accounts = w
        .control
        .machine_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(
        stopped_accounts
            .iter()
            .find(|a| a.login.as_deref() == Some("bob"))
            .unwrap()
            .status,
        "reprovision_required"
    );
    for person in [&w.bob, &w.dave, &Principal::LocalAdmin] {
        assert!(matches!(
            w.control.reprovision_accounts(person, "acme", "dev").await,
            Err(Error::Denied(_))
        ));
    }
    // Even a team owner has no implicit machine ownership.
    let client = w.db.connect().await;
    client
        .execute(
            "UPDATE team_members SET role='owner' WHERE team_id=$1 AND user_id=$2",
            &[&w.team.id, &w.dave.user_id()],
        )
        .await
        .unwrap();
    assert!(matches!(
        w.control.reprovision_accounts(&w.dave, "acme", "dev").await,
        Err(Error::Denied(_))
    ));
    let started = w
        .control
        .reprovision_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(started.state, "running");
    assert_eq!(names(&last_start_accounts(&w.control)), ["alice", "bob"]);
    let disk = w.control.rpc().disk(&started.host_machine_name);
    assert!(!disk.join("etc/sudoers.d/hearth").exists());
    let groups = std::fs::read_to_string(disk.join("etc/group")).unwrap();
    assert!(
        groups.lines().any(|line| line == "legacy-admin:x:1999:"),
        "{groups}"
    );
    let passwd = std::fs::read_to_string(disk.join("etc/passwd")).unwrap();
    for login in ["alice", "bob"] {
        assert!(passwd.contains(&format!(":/home/{login}:")), "{passwd}");
    }
    let accounts = w
        .control
        .machine_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert!(accounts.iter().all(|a| a.status == "active"));
    assert!(
        serde_json::to_value(&accounts)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.get("sudo").is_none())
    );
    w.control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &key)
        .await
        .unwrap();
    let success: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE machine_id=$1 AND actor_user_id=$2
          AND action='machine.configure' AND outcome='ok' AND detail->>'accounts_reprovision'='true'
          AND detail->>'policy'='unprivileged-v1'",
            &[&machine, &w.alice.user_id()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(success, 1);
}

#[tokio::test]
async fn missing_wrong_partial_duplicate_and_uncertain_receipts_never_release_quarantine() {
    use serde_json::json;
    // Each receipt confirms a running machine, so only its accounts are wrong.
    let running = |accounts: serde_json::Value| -> std::result::Result<serde_json::Value, String> {
        Ok(json!({"power": {"state": "running"}, "accounts": accounts}))
    };
    for receipt in [
        Ok(json!({"power": {"state": "running"}})),
        running(json!({"policy": "legacy", "active": ["alice", "bob"]})),
        running(json!({"active": ["alice", "bob"]})),
        running(json!({"policy": "unprivileged-v1", "active": ["alice"]})),
        running(json!({"policy": "unprivileged-v1", "active": ["alice", "alice"]})),
        running(json!({"policy": "unprivileged-v1", "active": ["alice", "bob", "root"]})),
        Err("host started but its reply was lost".to_string()),
    ] {
        let (w, machine) = quarantined_world().await;
        w.control
            .stop_machine(&w.alice, "acme", "dev")
            .await
            .unwrap();
        w.control.rpc().override_start_reply(receipt);
        assert!(
            w.control
                .reprovision_accounts(&w.alice, "acme", "dev")
                .await
                .is_err()
        );
        still_quarantined(&w, machine).await;
        assert!(
            w.control
                .start_machine(&w.alice, "acme", "dev")
                .await
                .is_err()
        );
        assert!(
            w.control
                .open_tunnel(&w.alice, "acme", "dev")
                .await
                .is_err()
        );
        // The real host acted before the reply was replaced: it must be stopped again.
        assert!(matches!(
            w.control
                .rpc()
                .host()
                .show(&hearth_control::service::host_machine_name(machine))
                .unwrap()
                .power,
            hearth_host::model::Power::Running { .. }
        ));
        let client = w.db.connect().await;
        let failed: i64 = client.query_one(
            "SELECT count(*) FROM audit_events WHERE machine_id=$1 AND action='machine.configure'
              AND outcome='failed' AND detail->>'reconciliation_required'='true'", &[&machine],
        ).await.unwrap().get(0);
        assert_eq!(failed, 1);
    }
}

#[tokio::test]
async fn reprovision_quarantine_clear_rolls_back_with_its_success_audit() {
    let (w, machine) = quarantined_world().await;
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let client = w.db.connect().await;
    client.batch_execute(
        "CREATE FUNCTION refuse_reprovision_audit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'simulated audit failure'; END $$;
         CREATE TRIGGER refuse_reprovision_audit BEFORE INSERT ON audit_events
         FOR EACH ROW WHEN (NEW.action='machine.configure' AND NEW.detail->>'accounts_reprovision'='true')
         EXECUTE FUNCTION refuse_reprovision_audit()",
    ).await.unwrap();
    w.control
        .reprovision_accounts(&w.alice, "acme", "dev")
        .await
        .expect_err("quarantine and audit commit together");
    still_quarantined(&w, machine).await;
    client
        .batch_execute("DROP TRIGGER refuse_reprovision_audit ON audit_events")
        .await
        .unwrap();
    // A failed commit cannot reuse the now-running guest as stop proof.
    assert!(
        w.control
            .reprovision_accounts(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    w.control
        .reprovision_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
}

#[tokio::test]
async fn someone_who_loses_access_is_locked_at_the_next_start_and_keeps_their_home() {
    let w = World::new().await;
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    w.control
        .revoke(&w.alice, "acme", "dev", w.bob_id)
        .await
        .unwrap();

    let status = |accounts: &[hearth_control::service::MachineAccount], login: &str| {
        accounts
            .iter()
            .find(|a| a.login.as_deref() == Some(login))
            .map(|a| a.status.clone())
    };
    let before = w
        .control
        .machine_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(
        status(&before, "bob").as_deref(),
        Some("locks_at_next_start")
    );

    restart(&w, &w.alice).await;
    assert_eq!(names(&last_start_accounts(&w.control)), vec!["alice"]);
    let after = w
        .control
        .machine_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(status(&after, "bob").as_deref(), Some("locked"));
    assert_eq!(status(&after, "alice").as_deref(), Some("active"));

    let disk = w.control.rpc().disk(&m.host_machine_name);
    let passwd = std::fs::read_to_string(disk.join("etc/passwd")).unwrap();
    assert!(passwd.contains(":/home/bob:/usr/sbin/nologin"), "{passwd}");
    assert!(disk.join("home/bob").is_dir(), "the home stays");
    assert!(!disk.join("etc/ssh/hearth_principals/bob").exists());
}

#[tokio::test]
async fn a_certificate_names_one_person_on_one_machine() {
    let w = World::new().await;
    let (eve, eve_p) = with_viewer(&w).await;
    let tmp = TempDir::new();
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", eve, MachineRole::Viewer)
        .await
        .unwrap();

    let issued = w
        .control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &user_key(&tmp, "bob"))
        .await
        .unwrap();
    assert_eq!(issued.login, "bob");
    assert_eq!(issued.principal, format!("{}.bob", m.host_machine_name));
    let text = common::inspect_certificate(&tmp, &issued.certificate);
    assert!(
        text.contains(&format!(
            "Principals: \n                {}.bob",
            m.host_machine_name
        )),
        "{text}"
    );
    assert!(
        !text.contains(&format!("                {}\n", m.host_machine_name)),
        "no machine-wide principal:\n{text}"
    );

    let agent = w
        .control
        .issue_agent_certificate(
            &w.bob,
            "acme",
            "dev",
            &user_key(&tmp, "agent"),
            Uuid::new_v4(),
            "c1",
        )
        .await
        .unwrap();
    assert_eq!(
        agent.login, "bob",
        "a thread's tools run as the person who started it"
    );
    assert_eq!(agent.principal, issued.principal);

    let viewer = w
        .control
        .issue_ssh_certificate(&eve_p, "acme", "dev", &user_key(&tmp, "eve"))
        .await;
    assert!(matches!(viewer, Err(Error::Denied(_))), "{viewer:?}");

    let client = w.db.connect().await;
    let recorded: String = client
        .query_one(
            "SELECT principal FROM ssh_certificates WHERE serial = $1",
            &[&(issued.serial as i64)],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(recorded, issued.principal);
}

#[tokio::test]
async fn a_running_machine_refuses_a_certificate_until_the_account_is_written() {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();

    let early = w
        .control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &user_key(&tmp, "bob"))
        .await;
    match early {
        Err(Error::Conflict(why)) => assert!(why.contains("next starts"), "{why}"),
        other => panic!("expected a conflict, got {other:?}"),
    }
    restart(&w, &w.alice).await;
    w.control
        .issue_ssh_certificate(&w.bob, "acme", "dev", &user_key(&tmp, "bob2"))
        .await
        .expect("written at the restart");
}

#[tokio::test]
async fn new_machines_trust_the_ca_but_give_root_no_certificate_principal() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let create = w
        .control
        .rpc()
        .calls()
        .into_iter()
        .find(|c| c["op"] == "create")
        .unwrap();
    assert!(
        create["cert_access"].get("principals").is_none(),
        "{create}"
    );
    assert!(
        create["cert_access"]["user_ca"]
            .as_str()
            .unwrap()
            .starts_with("ssh-")
    );
}

#[tokio::test]
async fn logins_are_assigned_once_unique_and_never_change() {
    let w = World::new().await;
    let other_alice = insert_user(&w.db.pool, "alice@elsewhere.test").await;
    let root_user = insert_user(&w.db.pool, "root@test").await;
    let client = w.db.pool.get().await.unwrap();
    let (a, ua) = people::identity(&*client, w.alice.user_id().unwrap())
        .await
        .unwrap();
    let (b, ub) = people::identity(&*client, other_alice).await.unwrap();
    let (r, _) = people::identity(&*client, root_user).await.unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("alice", "alice2"));
    assert_ne!(ua, ub);
    assert!(r.starts_with('u') && r != "root", "{r}");
    assert_eq!(
        people::identity(&*client, other_alice).await.unwrap(),
        (b.clone(), ub)
    );
    assert_eq!(
        w.control.my_login(&w.alice).await.unwrap().as_deref(),
        Some("alice")
    );

    let changed = client
        .execute(
            "UPDATE users SET unix_name = 'mallory' WHERE id = $1",
            &[&other_alice],
        )
        .await;
    assert!(changed.is_err(), "a login never changes once assigned");
}

#[tokio::test]
async fn a_login_lost_to_a_concurrent_request_moves_on_to_the_next_name() {
    let w = World::new().await;
    let first = insert_user(&w.db.pool, "racer@example.test").await;
    let second = insert_user(&w.db.pool, "racer@elsewhere.test").await;

    // Another request has claimed `racer` for the first person and not
    // committed yet, so the second request's check sees the name free.
    let mut holder = w.db.pool.get().await.unwrap();
    let claim = holder.transaction().await.unwrap();
    claim
        .execute(
            "UPDATE users SET unix_name = 'racer', unix_uid = nextval('user_unix_uid')
              WHERE id = $1",
            &[&first],
        )
        .await
        .unwrap();
    let pool = w.db.pool.clone();
    let racing = tokio::spawn(async move {
        let client = pool.get().await.unwrap();
        people::identity(&*client, second).await
    });

    // Its UPDATE waits on the unique index until the claim commits; then the
    // name is taken, and it must move on rather than fail.
    // The owner sees every session's wait state; a runtime role sees only its own.
    let observer = w.db.connect().await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let waiting: i64 = observer
            .query_one(
                "SELECT count(*) FROM pg_stat_activity
                  WHERE datname = current_database() AND wait_event_type = 'Lock'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if waiting > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the second request never waited on the claim"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    claim.commit().await.unwrap();

    let (login, _) = racing.await.unwrap().expect("a lost name is not an error");
    assert_eq!(login, "racer2");
    let first_login = people::identity(&*w.db.pool.get().await.unwrap(), first)
        .await
        .unwrap()
        .0;
    assert_eq!(first_login, "racer");
}

#[test]
fn the_control_plane_and_the_host_agree_on_names_and_principals() {
    assert_eq!(people::RESERVED, hearth_host::host::accounts::RESERVED);
    assert_eq!(
        people::principal("m-0123456789ab", "alice"),
        hearth_host::host::accounts::principal("m-0123456789ab", "alice")
    );
}

#[tokio::test]
async fn legacy_privilege_patch_is_not_an_operational_api() {
    let h = common::harness::Harness::new().await;
    let alice = h.login("alice").await;
    for login in ["alice", "reprovision"] {
        let (status, _, _) = h
            .call(
                "PATCH",
                &format!("/api/v1/teams/acme/machines/dev/accounts/{login}"),
                Some(&alice),
                Some(serde_json::json!({"sudo": true})),
            )
            .await;
        assert!(
            matches!(
                status,
                axum::http::StatusCode::NOT_FOUND | axum::http::StatusCode::METHOD_NOT_ALLOWED
            ),
            "{status}"
        );
    }
    assert!(
        h.app
            .control
            .rpc()
            .calls()
            .iter()
            .all(|call| call["op"] != "start")
    );
}

#[tokio::test]
async fn ordinary_start_also_requires_the_policy_receipt() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .rpc()
        .override_start_reply(Ok(serde_json::json!({"power": {"state": "running"}})));
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .expect_err("no legacy host success fallback");
    assert!(
        w.control
            .open_tunnel(&w.alice, "acme", "dev")
            .await
            .is_err(),
        "a host that already started must not bypass its missing receipt"
    );
    assert!(
        !people::has_live_account(
            &*w.db.pool.get().await.unwrap(),
            machine.id,
            w.alice.user_id().unwrap()
        )
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn reprovision_route_is_bodyless_owner_only_and_returns_the_started_machine() {
    use axum::http::StatusCode;
    use serde_json::json;
    let h = common::harness::Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/teams",
            Some(&admin),
            Some(json!({"slug":"acme", "name":"Acme"}))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    for email in ["alice@example.test", "bob@example.test"] {
        assert_eq!(
            h.call(
                "POST",
                "/api/v1/teams/acme/members",
                Some(&admin),
                Some(json!({"email":email, "role":"member"}))
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
    }
    let (created, machine, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines",
            Some(&alice),
            Some(json!({"name":"dev", "image":"ubuntu", "vcpus":1, "mem_mib":256})),
        )
        .await;
    assert_eq!(created, StatusCode::CREATED, "{machine}");
    let path = "/api/v1/teams/acme/machines/dev/accounts/reprovision";
    assert_eq!(
        h.call("POST", path, Some(&bob), None).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, started, _) = h.call("POST", path, Some(&alice), None).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["id"], machine["id"]);
    assert_eq!(started["state"], "running");
    assert_eq!(
        h.call("POST", path, Some(&alice), None).await.0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn wake_without_a_policy_receipt_quarantines_the_already_started_guest() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .rpc()
        .override_start_reply(Ok(serde_json::json!({"accounts":{"active":["alice"]}})));
    assert!(
        w.control
            .open_tunnel(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    assert!(
        !people::has_live_account(
            &*w.db.pool.get().await.unwrap(),
            machine.id,
            w.alice.user_id().unwrap()
        )
        .await
        .unwrap()
    );
    w.control.rpc().clear();
    assert!(
        w.control
            .open_tunnel(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    assert!(
        w.control.rpc().calls().is_empty(),
        "no running-host fallback after a failed receipt"
    );
}

#[tokio::test]
async fn revoked_historical_accounts_still_quarantine_the_machine_and_are_locked_by_owner_reprovision()
 {
    let (w, machine) = quarantined_world().await;
    w.control
        .revoke(&w.alice, "acme", "dev", w.bob_id)
        .await
        .unwrap();
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert!(
        w.control
            .start_machine(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    still_quarantined(&w, machine).await;
    let started = w
        .control
        .reprovision_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(names(&last_start_accounts(&w.control)), ["alice"]);
    let accounts = w
        .control
        .machine_accounts(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(
        accounts
            .iter()
            .find(|account| account.login.as_deref() == Some("bob"))
            .unwrap()
            .status,
        "locked"
    );
    let disk = w.control.rpc().disk(&started.host_machine_name);
    assert!(!disk.join("etc/ssh/hearth_principals/bob").exists());
    assert!(
        std::fs::read_to_string(disk.join("etc/passwd"))
            .unwrap()
            .contains(":/home/bob:/usr/sbin/nologin")
    );
}

#[tokio::test]
async fn a_written_legacy_account_without_sudo_history_needs_an_explicit_owner_policy_rewrite() {
    use hearth_control::hostrpc::HostRpc;
    use hearth_control::{db, registry};
    use serde_json::json;
    let before = db::MIGRATIONS
        .iter()
        .position(|migration| migration.version == 51)
        .unwrap();
    let database = common::TestDb::with_migrations(&db::MIGRATIONS[..before]).await;
    let mut client = database.connect().await;
    let (person, team, machine) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let host = registry::Host {
        id: Uuid::new_v4(),
        name: "h1".into(),
        ssh_user: "root".into(),
        ssh_address: "127.0.0.1".into(),
        ssh_port: 22,
        ssh_host_key: "fixture".into(),
        region: "local".into(),
        arch: "aarch64".into(),
    };
    let host_name = hearth_control::service::host_machine_name(machine);
    client
        .execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject,email,unix_name,unix_uid)
                     VALUES($1,'test','alice','alice@test','alice',2000)",
            &[&person],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'member')",
            &[&team, &person],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch)
                     VALUES($1,'h1','root','127.0.0.1',22,'fixture','local','aarch64')",
            &[&host.id],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state,created_by)
                     VALUES($1,$2,'dev',$3,$4,'ubuntu',1,256,'running',$5)",
        &[&machine, &team, &host.id, &host_name, &person]).await.unwrap();
    client
        .execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &person],
        )
        .await
        .unwrap();
    // Seed the only authority an old registry persisted: a written timestamp,
    // without any sudo grant history or a stored unprivileged policy receipt.
    client
        .execute(
            "INSERT INTO machine_accounts(machine_id,user_id,last_written_at)
                     VALUES($1,$2,clock_timestamp())",
            &[&machine, &person],
        )
        .await
        .unwrap();
    let legacy: bool = client
        .query_one(
            "SELECT NOT sudo AND sudo_changed_at IS NULL AND last_written_at IS NOT NULL
           FROM machine_accounts WHERE machine_id=$1",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    assert!(legacy);

    // The guest fixture is real in-process host behavior, not a receipt echo.
    // Do not construct the current control service against the old schema.
    let keys = TempDir::new();
    let ca = hearth_control::sshca::SshCa::ensure(&keys.0.join("user_ca")).unwrap();
    let rpc = FakeRpc::new();
    rpc.call(
        &host,
        &json!({"op":"create", "name":host_name, "image":"ubuntu",
        "vcpus":1, "mem_mib":256, "cert_access":{"user_ca":ca.public_key()}}),
    )
    .await
    .unwrap();
    rpc.call(
        &host,
        &json!({"op":"start", "name":host_name,
        "accounts":[{"name":"alice", "uid":2000}]}),
    )
    .await
    .unwrap();
    db::migrate(&mut client).await.unwrap();
    let control = Control::new(database.pool.clone(), rpc).with_ssh_ca(ca);
    let alice = user(person);
    let tmp = TempDir::new();
    let key = user_key(&tmp, "legacy");
    assert!(matches!(
        control
            .issue_ssh_certificate(&alice, "acme", "dev", &key)
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(control.open_tunnel(&alice, "acme", "dev").await.is_err());
    assert!(control.start_machine(&alice, "acme", "dev").await.is_err());
    assert_eq!(
        control
            .machine_accounts(&alice, "acme", "dev")
            .await
            .unwrap()[0]
            .status,
        "reprovision_required"
    );
    assert!(
        control
            .reprovision_accounts(&alice, "acme", "dev")
            .await
            .is_err(),
        "an already-running legacy guest cannot qualify"
    );
    control.stop_machine(&alice, "acme", "dev").await.unwrap();
    let started = control
        .reprovision_accounts(&alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(started.state, "running");
    assert_eq!(
        control
            .machine_accounts(&alice, "acme", "dev")
            .await
            .unwrap()[0]
            .status,
        "active"
    );
    control
        .issue_ssh_certificate(&alice, "acme", "dev", &key)
        .await
        .unwrap();
}

#[tokio::test]
async fn reprovision_refreshes_stale_stopped_state_when_host_is_running() {
    let (w, id) = quarantined_world().await;
    w.db.connect()
        .await
        .execute("UPDATE machines SET state='stopped' WHERE id=$1", &[&id])
        .await
        .unwrap();
    assert!(
        w.control
            .reprovision_accounts(&w.alice, "acme", "dev")
            .await
            .is_err()
    );
    assert_eq!(
        w.control
            .show_machine(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "running"
    );
    still_quarantined(&w, id).await;
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(
        w.control
            .reprovision_accounts(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "running"
    );
}

#[tokio::test]
async fn viewers_can_contact_current_owners_without_access_to_grants() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Viewer)
        .await
        .unwrap();
    let owners = w
        .control
        .machine_owner_contacts(&w.bob, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0]["email"], "alice@test");
    assert!(w.control.list_grants(&w.bob, "acme", "dev").await.is_err());
    assert!(
        w.control
            .machine_owner_contacts(&w.carol, "acme", "dev")
            .await
            .is_err()
    );
}
