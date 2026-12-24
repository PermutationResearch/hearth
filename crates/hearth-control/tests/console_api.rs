//! The API additions the web console needs: members, grants, machine
//! settings, the caller's sessions and certificates, and audit filters.

use crate::common;

use axum::http::StatusCode;
use common::harness::Harness;
use common::{TempDir, World, insert_user, user, user_key};
use hearth_control::Error;
use hearth_control::authz::{MachineRole, TeamRole};
use hearth_control::principal::Principal;
use hearth_control::service::{AuditFilter, NewMachine};

fn dev() -> NewMachine {
    NewMachine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

/// World plus "owen", the team's only owner.
async fn with_owner() -> (World, Principal, uuid::Uuid) {
    let w = World::new().await;
    let owen = insert_user(&w.db.pool, "owen@test").await;
    w.control
        .add_member(&Principal::LocalAdmin, "acme", owen, TeamRole::Owner)
        .await
        .unwrap();
    (w, user(owen), owen)
}

fn denied<T: std::fmt::Debug>(r: hearth_control::Result<T>) -> bool {
    matches!(r, Err(Error::Denied(_)))
}

#[tokio::test]
async fn members_are_listed_for_members_only() {
    let (w, _, _) = with_owner().await;
    let members = w.control.list_members(&w.alice, "acme").await.unwrap();
    let rows: Vec<(String, String)> = members
        .iter()
        .map(|m| (m.email.clone().unwrap(), m.role.clone()))
        .collect();
    assert_eq!(
        rows[0],
        ("owen@test".into(), "owner".into()),
        "owners first: {rows:?}"
    );
    assert_eq!(rows[1], ("dave@test".into(), "admin".into()));
    assert_eq!(rows.len(), 4);
    assert!(denied(w.control.list_members(&w.carol, "acme").await));
    w.db.drop_db().await;
}

#[tokio::test]
async fn admins_change_roles_but_only_owners_make_or_unmake_owners() {
    let (w, owen, owen_id) = with_owner().await;
    w.control
        .set_member_role(&w.dave, "acme", w.bob_id, TeamRole::Admin)
        .await
        .unwrap();
    assert!(
        denied(
            w.control
                .set_member_role(&w.dave, "acme", w.bob_id, TeamRole::Owner)
                .await
        ),
        "an admin cannot make an owner"
    );
    assert!(
        denied(
            w.control
                .set_member_role(&w.dave, "acme", owen_id, TeamRole::Member)
                .await
        ),
        "an admin cannot demote an owner"
    );
    assert!(
        denied(w.control.remove_member(&w.dave, "acme", owen_id).await),
        "an admin cannot remove an owner"
    );
    assert!(
        denied(
            w.control
                .set_member_role(&w.alice, "acme", w.bob_id, TeamRole::Member)
                .await
        ),
        "a member manages nobody"
    );
    w.control
        .set_member_role(&owen, "acme", w.bob_id, TeamRole::Owner)
        .await
        .unwrap();
    let audit = w.audit().await;
    assert!(
        audit
            .iter()
            .any(|(a, o, who)| a == "team.members" && o == "denied" && *who == w.dave.user_id()),
        "{audit:?}"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_team_always_keeps_an_owner() {
    let (w, owen, owen_id) = with_owner().await;
    let demote = w
        .control
        .set_member_role(&owen, "acme", owen_id, TeamRole::Admin)
        .await;
    assert!(matches!(demote, Err(Error::Conflict(_))), "{demote:?}");
    let remove = w.control.remove_member(&owen, "acme", owen_id).await;
    assert!(matches!(remove, Err(Error::Conflict(_))), "{remove:?}");
    w.control
        .set_member_role(&owen, "acme", w.bob_id, TeamRole::Owner)
        .await
        .unwrap();
    w.control
        .set_member_role(&owen, "acme", owen_id, TeamRole::Admin)
        .await
        .unwrap();
    w.db.drop_db().await;
}

#[tokio::test]
async fn adding_never_changes_an_existing_members_role() {
    let (w, _, _) = with_owner().await;
    assert!(
        denied(
            w.control
                .add_member(&w.dave, "acme", w.bob_id, TeamRole::Owner)
                .await
        ),
        "owner role needs an owner"
    );
    let again = w
        .control
        .add_member(&w.dave, "acme", w.bob_id, TeamRole::Admin)
        .await;
    assert!(matches!(again, Err(Error::Conflict(_))), "{again:?}");
    let roles = w.control.list_members(&w.dave, "acme").await.unwrap();
    assert!(
        roles
            .iter()
            .any(|m| m.email.as_deref() == Some("bob@test") && m.role == "member")
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn removing_a_member_also_drops_their_machine_grants() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    w.control
        .remove_member(&w.dave, "acme", w.bob_id)
        .await
        .unwrap();
    w.control
        .add_member(&w.dave, "acme", w.bob_id, TeamRole::Member)
        .await
        .unwrap();
    assert!(
        denied(w.control.start_machine(&w.bob, "acme", "dev").await),
        "re-adding must not bring old grants back"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn grants_are_listed_for_whoever_may_share() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    let grants = w
        .control
        .list_grants(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let rows: Vec<(String, String)> = grants
        .iter()
        .map(|g| (g.email.clone().unwrap(), g.role.clone()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("alice@test".into(), "owner".into()),
            ("bob@test".into(), "editor".into())
        ]
    );
    assert!(
        denied(w.control.list_grants(&w.bob, "acme", "dev").await),
        "an editor cannot see who else has access"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn owners_set_the_idle_limit_within_bounds() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Editor)
        .await
        .unwrap();
    let m = w
        .control
        .configure_machine(&w.alice, "acme", "dev", Some(45))
        .await
        .unwrap();
    assert_eq!(m.idle_stop_minutes, 45);
    for bad in [0, 1441] {
        let r = w
            .control
            .configure_machine(&w.alice, "acme", "dev", Some(bad))
            .await;
        assert!(matches!(r, Err(Error::Invalid(_))), "{bad}: {r:?}");
    }
    assert!(denied(
        w.control
            .configure_machine(&w.bob, "acme", "dev", Some(10))
            .await
    ));
    assert!(
        w.audit()
            .await
            .iter()
            .any(|(a, o, _)| a == "machine.configure" && o == "ok")
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn people_see_their_own_certificates_with_string_serials() {
    let w = World::new().await;
    let tmp = TempDir::new();
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let issued = w
        .control
        .issue_ssh_certificate(&w.alice, "acme", "dev", &user_key(&tmp, "k"))
        .await
        .unwrap();

    let mine = w.control.my_certificates(&w.alice, 10).await.unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(
        mine[0]["serial"],
        issued.serial.to_string(),
        "serials travel as strings"
    );
    assert_eq!(
        (mine[0]["team"].as_str(), mine[0]["machine"].as_str()),
        (Some("acme"), Some("dev"))
    );
    assert!(
        w.control
            .my_certificates(&w.bob, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(serde_json::to_value(&issued).unwrap()["serial"].is_string());

    w.control
        .delete_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let mine = w.control.my_certificates(&w.alice, 10).await.unwrap();
    assert!(
        mine[0]["machine"].is_null(),
        "kept after the machine is gone: {}",
        mine[0]
    );
    w.db.drop_db().await;
}

async fn page(
    w: &World,
    f: AuditFilter,
) -> hearth_control::Result<hearth_control::service::AuditPage> {
    w.control.audit_log(&w.dave, "acme", &f).await
}

#[tokio::test]
async fn the_audit_log_filters_and_pages() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let _ = w.control.start_machine(&w.bob, "acme", "dev").await; // denied

    let denied_rows = page(
        &w,
        AuditFilter {
            outcome: Some("denied".into()),
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !denied_rows.rows.is_empty() && denied_rows.rows.iter().all(|r| r["outcome"] == "denied")
    );
    let bob = page(
        &w,
        AuditFilter {
            actor: Some("BOB@test".into()),
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !bob.rows.is_empty() && bob.rows.iter().all(|r| r["actor_email"] == "bob@test"),
        "case-insensitive email"
    );
    let machine = page(
        &w,
        AuditFilter {
            machine: Some("dev".into()),
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(machine.rows.iter().all(|r| r["machine"] == "dev"));

    let all = page(
        &w,
        AuditFilter {
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let first = page(
        &w,
        AuditFilter {
            limit: 2,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let second = page(
        &w,
        AuditFilter {
            limit: 2,
            before: first.next_before,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let ids = |p: &hearth_control::service::AuditPage| {
        p.rows
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    let mut paged = ids(&first);
    paged.extend(ids(&second));
    assert_eq!(
        paged,
        ids(&all)[..4].to_vec(),
        "pages continue without overlap"
    );
    assert!(first.next_before.is_some());

    let bad = page(
        &w,
        AuditFilter {
            outcome: Some("maybe".into()),
            limit: 10,
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(bad, Err(Error::Invalid(_))));
    let missing = page(
        &w,
        AuditFilter {
            machine: Some("nope".into()),
            limit: 10,
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(missing, Err(Error::NotFound(_))));
    w.db.drop_db().await;
}

#[tokio::test]
async fn people_list_and_revoke_only_their_own_sessions() {
    let h = Harness::new().await;
    let a1 = h.login_cli("alice").await;
    let a2 = h.login_cli("alice").await;
    let b = h.login_cli("bob").await;
    let bearer = |t: &str| format!("Bearer {t}");

    let (status, list, _) = h
        .send(
            "GET",
            "/api/v1/me/sessions",
            &[("authorization", &bearer(&a1))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let list = list.as_array().unwrap().clone();
    assert_eq!(list.len(), 2, "alice has two sessions: {list:?}");
    assert_eq!(list.iter().filter(|s| s["current"] == true).count(), 1);

    let (_, bobs, _) = h
        .send(
            "GET",
            "/api/v1/me/sessions",
            &[("authorization", &bearer(&b))],
            None,
        )
        .await;
    let bob_session = bobs[0]["id"].as_str().unwrap().to_string();
    let (status, _, _) = h
        .send(
            "DELETE",
            &format!("/api/v1/me/sessions/{bob_session}"),
            &[("authorization", &bearer(&a1))],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "another person's session is not alice's to revoke"
    );
    assert_eq!(
        h.send("GET", "/api/v1/me", &[("authorization", &bearer(&b))], None)
            .await
            .0,
        StatusCode::OK
    );

    let (status, body, _) = h
        .send(
            "DELETE",
            "/api/v1/me/sessions",
            &[("authorization", &bearer(&a1))],
            None,
        )
        .await;
    assert_eq!(
        (status, body["revoked"].clone()),
        (StatusCode::OK, serde_json::json!(1))
    );
    assert_eq!(
        h.send(
            "GET",
            "/api/v1/me",
            &[("authorization", &bearer(&a2))],
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.send(
            "GET",
            "/api/v1/me",
            &[("authorization", &bearer(&a1))],
            None
        )
        .await
        .0,
        StatusCode::OK,
        "the current session stays"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn machine_replies_carry_the_callers_own_grant_and_whether_they_may_share() {
    let h = Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let carol = h.login("carol").await;
    let b = |t: &str| format!("Bearer {t}");
    h.send(
        "POST",
        "/api/v1/teams",
        &[("authorization", &b(&admin))],
        Some(serde_json::json!({"slug": "acme", "name": "Acme"})),
    )
    .await;
    for (email, role) in [
        ("alice@example.test", "member"),
        ("bob@example.test", "member"),
        ("carol@example.test", "admin"),
    ] {
        h.send(
            "POST",
            "/api/v1/teams/acme/members",
            &[("authorization", &b(&admin))],
            Some(serde_json::json!({"email": email, "role": role})),
        )
        .await;
    }
    h.send(
        "POST",
        "/api/v1/teams/acme/machines",
        &[("authorization", &b(&alice))],
        Some(serde_json::json!({"name": "dev", "image": "ubuntu"})),
    )
    .await;
    h.send(
        "PUT",
        "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
        &[("authorization", &b(&alice))],
        Some(serde_json::json!({"role": "viewer"})),
    )
    .await;

    let role = |t: String| {
        let h = &h;
        async move {
            let (status, m, _) = h
                .send(
                    "GET",
                    "/api/v1/teams/acme/machines/dev",
                    &[("authorization", &format!("Bearer {t}"))],
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{m}");
            (m["my_role"].clone(), m["can_share"].clone())
        }
    };
    let none = serde_json::Value::Null;
    assert_eq!(role(alice.clone()).await, ("owner".into(), true.into()));
    assert_eq!(role(bob.clone()).await, ("viewer".into(), false.into()));
    // Being the team's owner or an admin is no role on a machine; they may
    // still grant one, themselves included.
    assert_eq!(
        role(admin.clone()).await,
        (none.clone(), true.into()),
        "the team's owner holds no role on a machine without a grant"
    );
    assert_eq!(
        role(carol.clone()).await,
        (none, true.into()),
        "a team admin holds no role on a machine without a grant"
    );
    let (_, list, _) = h
        .send(
            "GET",
            "/api/v1/teams/acme/machines",
            &[("authorization", &b(&bob))],
            None,
        )
        .await;
    assert_eq!(list[0]["my_role"], "viewer");
    h.db.drop_db().await;
}

#[tokio::test]
async fn signed_in_people_see_the_hosts_images() {
    let h = Harness::new().await;
    let t = h.login("alice").await;
    let (status, images, _) = h
        .send(
            "GET",
            "/api/v1/images",
            &[("authorization", &format!("Bearer {t}"))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{images}");
    assert_eq!(images[0]["name"], "ubuntu");
    assert!(
        images[0].get("kernel_path").is_none(),
        "host paths stay on the host"
    );
    assert_eq!(
        h.send("GET", "/api/v1/images", &[], None).await.0,
        StatusCode::UNAUTHORIZED
    );
    h.db.drop_db().await;
}
