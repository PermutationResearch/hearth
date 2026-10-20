//! Defect 4 of the 2026-10-20 conformance review: a database-only change and
//! its audit row commit together or not at all. Each case makes the audit
//! insert for one action fail, makes the change through the real route, and
//! checks the change did not happen. Real routes and PostgreSQL.
mod common;

use std::time::Duration;

use common::agent::{World, world};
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

    // With the audit working again, every change goes through.
    let (status, body) = w
        .call(&w.alice, "PUT", grant, Some(json!({"role": "editor"})))
        .await;
    assert!(status.is_success(), "{body}");
    assert_eq!(grant_role(&w).await["role"], "editor");
}
