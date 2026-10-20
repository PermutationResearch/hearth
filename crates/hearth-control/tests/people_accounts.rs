//! People's accounts on machines (slice 3 piece 1, K-D1 B): who gets one,
//! what a start sends the host, sudo, locking, and certificates that name
//! one person on one machine.

mod common;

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
    // The owner, an editor, and a team admin (who may connect to every
    // machine); not a viewer, and not someone outside the team.
    assert_eq!(names(&accounts), vec!["alice", "bob", "dave"]);
    let uids: Vec<i64> = accounts
        .iter()
        .map(|a| a["uid"].as_i64().unwrap())
        .collect();
    assert!(uids.iter().all(|u| (2000..=59_999).contains(u)), "{uids:?}");
    let mut distinct = uids.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "{uids:?}");
    assert!(
        accounts.iter().all(|a| a["sudo"] == false),
        "sudo is an explicit grant, never a default, even for the owner: {accounts:?}"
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
async fn sudo_is_granted_by_the_owner_only_audited_and_sent_at_the_next_start() {
    let w = World::new().await;
    w.control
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

    let err = w
        .control
        .set_account_sudo(&w.bob, "acme", "dev", "bob", true)
        .await
        .expect_err("an editor cannot grant sudo, not even to themself");
    assert!(matches!(err, Error::Denied(_)), "{err:?}");

    let view = w
        .control
        .set_account_sudo(&w.alice, "acme", "dev", "bob", true)
        .await
        .unwrap();
    assert!(view.sudo);
    assert_eq!(view.status, "active");
    // Recorded now, written at the next start.
    assert!(
        last_start_accounts(&w.control)
            .iter()
            .all(|a| a["sudo"] == false)
    );
    restart(&w, &w.alice).await;
    let accounts = last_start_accounts(&w.control);
    let bob = accounts.iter().find(|a| a["name"] == "bob").unwrap();
    assert_eq!(bob["sudo"], true);
    assert_eq!(
        accounts.iter().find(|a| a["name"] == "alice").unwrap()["sudo"],
        false
    );

    let audit = w.audit().await;
    assert!(
        audit
            .iter()
            .any(|(action, outcome, _)| action == "machine.configure" && outcome == "ok"),
        "{audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|(action, outcome, _)| action == "machine.configure" && outcome == "denied"),
        "{audit:?}"
    );

    let missing = w
        .control
        .set_account_sudo(&w.alice, "acme", "dev", "carol", true)
        .await;
    assert!(matches!(missing, Err(Error::NotFound(_))), "{missing:?}");
}

#[tokio::test]
async fn sudo_changes_roll_back_when_their_audit_cannot_be_written() {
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
    client
        .batch_execute(
            "CREATE FUNCTION refuse_sudo_audit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'simulated audit failure'; END $$",
        )
        .await
        .unwrap();
    let mut expected = Vec::new();
    for sudo in [true, false] {
        client
            .batch_execute(
                "CREATE TRIGGER refuse_sudo_audit BEFORE INSERT ON audit_events
             FOR EACH ROW WHEN (NEW.action = 'machine.configure' AND NEW.detail ? 'sudo')
             EXECUTE FUNCTION refuse_sudo_audit()",
            )
            .await
            .unwrap();
        w.control
            .set_account_sudo(&w.alice, "acme", "dev", "bob", sudo)
            .await
            .expect_err("a failed audit must roll back the sudo change");
        let stored: bool = client
            .query_one(
                "SELECT sudo FROM machine_accounts WHERE machine_id = $1 AND user_id = $2",
                &[&machine.id, &w.bob_id],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(stored, !sudo);
        client
            .batch_execute("DROP TRIGGER refuse_sudo_audit ON audit_events")
            .await
            .unwrap();
        let changed = w
            .control
            .set_account_sudo(&w.alice, "acme", "dev", "bob", sudo)
            .await
            .unwrap();
        assert_eq!(changed.sudo, sudo);
        expected.push((w.alice.user_id().unwrap(), sudo));
        let events: Vec<(Uuid, bool)> = client
            .query(
                "SELECT actor_user_id, (detail->>'sudo')::boolean FROM audit_events
             WHERE machine_id = $1 AND action = 'machine.configure' AND outcome = 'ok'
               AND detail->>'account' = 'bob' ORDER BY id",
                &[&machine.id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        assert_eq!(
            events, expected,
            "exactly the committed changes belong in the audit history"
        );
    }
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
    assert_eq!(
        names(&last_start_accounts(&w.control)),
        vec!["alice", "dave"]
    );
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
    assert_eq!(
        create["cert_access"]["principals"],
        serde_json::json!([]),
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
    let (a, ua) = people::identity(&**client, w.alice.user_id().unwrap())
        .await
        .unwrap();
    let (b, ub) = people::identity(&**client, other_alice).await.unwrap();
    let (r, _) = people::identity(&**client, root_user).await.unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("alice", "alice2"));
    assert_ne!(ua, ub);
    assert!(r.starts_with('u') && r != "root", "{r}");
    assert_eq!(
        people::identity(&**client, other_alice).await.unwrap(),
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
        people::identity(&**client, second).await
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
    let first_login = people::identity(&**w.db.pool.get().await.unwrap(), first)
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
