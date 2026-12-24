use crate::common;

use common::{FakeRpc, TestDb, World};
use hearth_control::Error;
use hearth_control::authz::{MachineRole, TeamRole};
use hearth_control::principal::Principal;
use hearth_control::service::{Control, MachineResize, NewMachine};

fn dev(name: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 2,
        mem_mib: 512,
        disk_gib: None,
        region: None,
    }
}

fn user_id(p: &Principal) -> uuid::Uuid {
    p.user_id().unwrap()
}

#[tokio::test]
async fn a_member_creates_a_machine_and_owns_it() {
    let w = World::new().await;
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();

    assert_eq!(m.state, "stopped");
    assert_eq!(m.guest_ip.as_deref(), Some("172.30.0.6"));
    assert!(
        m.guest_host_key
            .as_deref()
            .unwrap_or("")
            .starts_with("ssh-ed25519 ")
    );
    assert!(m.host_machine_name.starts_with("m-") && m.host_machine_name.len() == 14);
    assert_eq!(
        w.control.rpc().host_machines(),
        vec![m.host_machine_name.clone()]
    );

    let client = w.db.connect().await;
    let role: String = client
        .query_one(
            "SELECT role FROM machine_grants WHERE machine_id = $1 AND user_id = $2",
            &[&m.id, &user_id(&w.alice)],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(role, "owner");
    assert!(
        w.audit().await.contains(&(
            "machine.create".into(),
            "ok".into(),
            Some(user_id(&w.alice))
        )),
        "{:?}",
        w.audit().await
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_viewer_cannot_start_and_the_host_is_never_asked() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Viewer)
        .await
        .unwrap();
    w.control.rpc().clear();

    let err = w
        .control
        .start_machine(&w.bob, "acme", "dev")
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Denied(_)), "{err}");
    assert!(
        w.control.rpc().calls().is_empty(),
        "denied action reached the host: {:?}",
        w.control.rpc().ops()
    );
    assert!(
        w.audit()
            .await
            .contains(&("machine.start".into(), "denied".into(), Some(w.bob_id)))
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn an_editor_starts_and_stops_and_the_registry_follows_the_host() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();

    let running = w
        .control
        .start_machine(&w.bob, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(running.state, "running");
    let stopped = w.control.stop_machine(&w.bob, "acme", "dev").await.unwrap();
    assert_eq!(stopped.state, "stopped");
    assert_eq!(stopped.last_stop.as_deref(), Some("clean"));
    w.db.drop_db().await;
}

#[tokio::test]
async fn outsiders_cannot_tell_a_missing_team_from_a_forbidden_one() {
    let w = World::new().await;
    let existing = w.control.list_machines(&w.carol, "acme").await.unwrap_err();
    let missing = w.control.list_machines(&w.carol, "nope").await.unwrap_err();
    assert!(matches!(existing, Error::Denied(_)) && matches!(missing, Error::Denied(_)));
    assert_eq!(
        existing.message().replace("acme", "X"),
        missing.message().replace("nope", "X"),
        "the two denials must read the same"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_machine_named_by_team_and_name_keeps_each_refusal() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    // An outsider: an existing machine and a missing team read the same.
    let existing = w
        .control
        .start_machine(&w.carol, "acme", "dev")
        .await
        .unwrap_err();
    let missing = w
        .control
        .start_machine(&w.carol, "nope", "dev")
        .await
        .unwrap_err();
    assert!(matches!(existing, Error::Denied(_)), "{existing}");
    assert_eq!(
        existing.message().replace("acme", "X"),
        missing.message().replace("nope", "X"),
        "the two denials must read the same"
    );
    // A member learns a name is free; the local admin, that a team is.
    let free = w
        .control
        .start_machine(&w.alice, "acme", "nothing")
        .await
        .unwrap_err();
    assert!(matches!(free, Error::NotFound(_)), "{free}");
    let no_team = w
        .control
        .start_machine(&Principal::LocalAdmin, "nope", "dev")
        .await
        .unwrap_err();
    assert!(matches!(no_team, Error::NotFound(_)), "{no_team}");
    // It sees the team, then holds no role on the machine: refused by
    // authorization, and audited.
    let no_role = w
        .control
        .start_machine(&Principal::LocalAdmin, "acme", "dev")
        .await
        .unwrap_err();
    assert!(
        matches!(&no_role, Error::Denied(m) if m.contains("not allowed")),
        "{no_role}"
    );
    assert!(
        w.audit()
            .await
            .contains(&("machine.start".into(), "denied".into(), None))
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn leaving_the_team_ends_machine_access_despite_old_grants() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Owner)
        .await
        .unwrap();
    w.control
        .start_machine(&w.bob, "acme", "dev")
        .await
        .unwrap();

    let client = w.db.connect().await;
    client
        .execute(
            "DELETE FROM team_members WHERE team_id = $1 AND user_id = $2",
            &[&w.team.id, &w.bob_id],
        )
        .await
        .unwrap();

    let err = w
        .control
        .stop_machine(&w.bob, "acme", "dev")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    w.db.drop_db().await;
}

#[tokio::test]
async fn team_admins_see_every_machine_but_act_only_on_a_grant_they_are_given() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();

    // Being a team admin is no role on the machine.
    let roles = w
        .control
        .my_roles(
            &w.dave,
            &w.control.list_machines(&w.dave, "acme").await.unwrap(),
        )
        .await
        .unwrap();
    assert!(
        roles.is_empty(),
        "an admin holds no role by default: {roles:?}"
    );
    let err = w
        .control
        .start_machine(&w.dave, "acme", "dev")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    assert!(
        w.control.list_grants(&w.dave, "acme", "dev").await.is_ok(),
        "admins see who holds what"
    );

    // An admin may grant a role, to themselves too, and the grant is audited.
    let dave = user_id(&w.dave);
    w.control
        .grant(&w.dave, "acme", "dev", dave, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .start_machine(&w.dave, "acme", "dev")
        .await
        .unwrap();
    let audit = w.audit().await;
    assert!(
        audit.contains(&("machine.start".into(), "denied".into(), Some(dave))),
        "{audit:?}"
    );
    assert!(
        audit.contains(&("machine.share".into(), "ok".into(), Some(dave))),
        "{audit:?}"
    );

    let names = |ms: Vec<hearth_control::registry::Machine>| {
        ms.into_iter().map(|m| m.name).collect::<Vec<_>>()
    };
    assert_eq!(
        names(w.control.list_machines(&w.dave, "acme").await.unwrap()),
        vec!["dev"]
    );
    assert_eq!(
        names(w.control.list_machines(&w.alice, "acme").await.unwrap()),
        vec!["dev"]
    );
    assert!(
        w.control
            .list_machines(&w.bob, "acme")
            .await
            .unwrap()
            .is_empty()
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn an_unconfirmed_host_failure_preserves_its_reservation_and_is_audited() {
    let w = World::new().await;
    w.control.rpc().fail_next("no space left on pool");

    let err = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap_err();

    assert_eq!(err, Error::Host("no space left on pool".into()));
    let client = w.db.connect().await;
    let count: i64 = client
        .query_one("SELECT count(*) FROM machines", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        count, 1,
        "an unconfirmed host failure must retain its stable reservation"
    );
    assert!(w.audit().await.contains(&(
        "machine.create".into(),
        "failed".into(),
        Some(user_id(&w.alice))
    )));
    // A retry cannot allocate a second identity while the first is uncertain.
    assert!(matches!(
        w.control
            .create_machine(&w.alice, "acme", &dev("dev"))
            .await,
        Err(Error::Conflict(_))
    ));
    w.db.drop_db().await;
}

#[tokio::test]
async fn names_are_unique_per_team_not_per_host() {
    let w = World::new().await;
    let admin = Principal::LocalAdmin;
    w.control.create_team(&admin, "beta", "Beta").await.unwrap();
    w.control
        .add_member(&admin, "beta", user_id(&w.alice), TeamRole::Member)
        .await
        .unwrap();

    let a = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let b = w
        .control
        .create_machine(&w.alice, "beta", &dev("dev"))
        .await
        .unwrap();
    assert_ne!(a.host_machine_name, b.host_machine_name);

    w.control.rpc().clear();
    let err = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err}");
    assert!(
        w.control.rpc().calls().is_empty(),
        "a duplicate must be refused before the host is asked"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn clone_resize_and_delete_go_through_the_host() {
    let w = World::new().await;
    let src = w
        .control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let copy = w
        .control
        .clone_machine(&w.alice, "acme", "dev", "dev2")
        .await
        .unwrap();
    assert_eq!(copy.cloned_from, Some(src.id));
    assert_ne!(copy.guest_ip, src.guest_ip);

    let resized = w
        .control
        .resize_machine(
            &w.alice,
            "acme",
            "dev2",
            MachineResize {
                vcpus: Some(4),
                disk_gib: Some(4),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((resized.vcpus, resized.disk_gib), (4, Some(4)));

    w.control
        .delete_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(
        w.control.rpc().host_machines(),
        vec![copy.host_machine_name.clone()]
    );
    let left = w
        .control
        .show_machine(&w.alice, "acme", "dev2")
        .await
        .unwrap();
    assert_eq!(left.cloned_from, None, "the source is gone");
    w.db.drop_db().await;
}

#[tokio::test]
async fn grants_go_only_to_team_members() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let carol = w.carol.user_id().unwrap();
    let err = w
        .control
        .grant(&w.alice, "acme", "dev", carol, MachineRole::Editor)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    w.db.drop_db().await;
}

#[tokio::test]
async fn the_local_admin_manages_the_installation_but_not_machines() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev("dev"))
        .await
        .unwrap();
    let err = w
        .control
        .start_machine(&Principal::LocalAdmin, "acme", "dev")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    let err = w
        .control
        .create_machine(&Principal::LocalAdmin, "acme", &dev("other"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    w.db.drop_db().await;
}

#[tokio::test]
async fn audit_rows_cannot_be_changed_or_removed() {
    let w = World::new().await;
    let client = w.db.connect().await;
    let update = client
        .execute("UPDATE audit_events SET outcome = 'ok'", &[])
        .await
        .unwrap_err();
    let delete = client
        .execute("DELETE FROM audit_events", &[])
        .await
        .unwrap_err();
    let truncate = client
        .batch_execute("TRUNCATE audit_events")
        .await
        .unwrap_err();
    for err in [update, delete, truncate] {
        let text = err
            .as_db_error()
            .map(|e| e.message().to_string())
            .unwrap_or_default();
        assert!(text.contains("append-only"), "{err}");
    }
    w.db.drop_db().await;
}

#[tokio::test]
async fn enrollment_refuses_a_malformed_host_key() {
    let db = TestDb::new().await;
    let control = Control::new(db.pool.clone(), FakeRpc::new());
    let err = control
        .enroll_host(
            &Principal::LocalAdmin,
            &hearth_control::service::HostEnrollment {
                name: "h1".into(),
                ssh_user: "root".into(),
                ssh_address: "127.0.0.1".into(),
                ssh_port: 22,
                ssh_host_key: "ssh-ed25519 AAAA\n127.0.0.1 ssh-ed25519 AAAAattacker".into(),
                region: "local".into(),
                arch: "aarch64".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    db.drop_db().await;
}
