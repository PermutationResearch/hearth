//! Warfare public inventory, ownership and certificate revocation through public APIs.
use crate::common;

use axum::http::StatusCode;
use common::harness::Harness;
use common::{TempDir, World};
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::service::NewMachine;
use hearth_control::warfare::RegisterWarfareKey;
use serde_json::json;

fn p256(tmp: &TempDir) -> String {
    let file = tmp.0.join("device");
    assert!(
        std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ecdsa", "-b", "256", "-N", "", "-f"])
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    std::fs::read_to_string(file.with_extension("pub"))
        .unwrap()
        .trim()
        .to_string()
}
fn request(key: &str, name: &str) -> RegisterWarfareKey {
    RegisterWarfareKey {
        device_name: name.into(),
        public_key: key.into(),
    }
}

#[tokio::test]
async fn own_inventory_deduplicates_comments_and_never_resurrects_revoked_keys() {
    let w = World::new().await;
    let tmp = TempDir::new();
    let public = p256(&tmp);
    let a = w
        .control
        .register_warfare_key(&w.alice, request(&public, "Mac one"))
        .await
        .unwrap();
    let blob = public
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    let same = w
        .control
        .register_warfare_key(
            &w.alice,
            request(&format!("{blob} another comment"), "new metadata"),
        )
        .await
        .unwrap();
    assert_eq!(a.id, same.id);
    assert_eq!(
        same.device_name, "Mac one",
        "duplicate requests cannot edit identity metadata"
    );
    assert!(w.control.warfare_keys(&w.bob).await.unwrap().is_empty());
    assert!(matches!(
        w.control.revoke_warfare_key(&w.bob, a.id).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        w.control.warfare_keys(&Principal::LocalAdmin).await,
        Err(Error::Denied(_))
    ));
    w.control.revoke_warfare_key(&w.alice, a.id).await.unwrap();
    w.control.revoke_warfare_key(&w.alice, a.id).await.unwrap();
    let list = w.control.warfare_keys(&w.alice).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].revoked_at_unix.is_some());
    assert!(matches!(
        w.control
            .register_warfare_key(&w.alice, request(&public, "again"))
            .await,
        Err(Error::Conflict(_))
    ));
    w.db.drop_db().await;
}

#[tokio::test]
async fn revoked_device_keys_cannot_receive_another_ssh_certificate() {
    let w = World::new().await;
    let tmp = TempDir::new();
    let public = p256(&tmp);
    w.control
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
    let key = w
        .control
        .register_warfare_key(&w.alice, request(&public, "Mac"))
        .await
        .unwrap();
    let issued = w
        .control
        .issue_ssh_certificate(&w.alice, "acme", "dev", &public)
        .await
        .unwrap();
    assert!(
        issued
            .certificate
            .starts_with("ecdsa-sha2-nistp256-cert-v01@openssh.com ")
    );
    w.control
        .revoke_warfare_key(&w.alice, key.id)
        .await
        .unwrap();
    assert!(matches!(
        w.control
            .issue_ssh_certificate(&w.alice, "acme", "dev", &public)
            .await,
        Err(Error::Denied(_))
    ));
    // A different fresh key keeps the existing certificate path; inventory is
    // not an allow-list and does not claim to revoke the person's OIDC account.
    let fresh_dir = TempDir::new();
    let fresh = p256(&fresh_dir);
    w.control
        .issue_ssh_certificate(&w.alice, "acme", "dev", &fresh)
        .await
        .unwrap();
    w.db.drop_db().await;
}

#[tokio::test]
async fn api_authentication_ownership_csrf_and_public_only_input() {
    let h = Harness::new().await;
    let path = "/api/v1/me/warfare/keys";
    assert_eq!(
        h.call("GET", path, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let tmp = TempDir::new();
    let key = p256(&tmp);
    let (status, registered, _) = h
        .call(
            "POST",
            path,
            Some(&alice),
            Some(json!({"device_name":"Mac", "public_key":key})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{registered}");
    let id = registered["id"].as_str().unwrap();
    assert_eq!(h.call("GET", path, Some(&bob), None).await.1, json!([]));
    assert_eq!(
        h.call("DELETE", &format!("{path}/{id}"), Some(&bob), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call(
            "POST",
            path,
            Some(&alice),
            Some(json!({"device_name":"Mac", "public_key":key,"private_key":"forbidden"}))
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (cookie, _, _) = h.web_login("browser", "/").await;
    let cookie = format!("hearth_session={cookie}");
    assert_eq!(
        h.send(
            "POST",
            path,
            &[("cookie", &cookie)],
            Some(json!({"device_name":"Mac", "public_key":key}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn migration_upgrades_existing_users_and_allows_owner_deletion_cascade() {
    use common::{TestDb, insert_user, user};
    use hearth_control::db::{self, MIGRATIONS};
    use hearth_control::service::Control;
    let db = TestDb::with_migrations(&MIGRATIONS[..21]).await;
    let id = insert_user(&db.pool, "existing@test").await;
    let mut client = db.connect().await;
    // From 21, the Warfare migration (22) applies first, then every later one.
    let later: Vec<_> = MIGRATIONS[21..].iter().map(|m| m.version).collect();
    assert_eq!(later.first(), Some(&22));
    assert_eq!(db::migrate(&mut client).await.unwrap(), later);
    let control = Control::new(db.pool.clone(), common::FakeRpc::new());
    let tmp = TempDir::new();
    let key = control
        .register_warfare_key(&user(id), request(&p256(&tmp), "Mac"))
        .await
        .unwrap();
    assert!(
        client
            .execute("DELETE FROM warfare_keys WHERE id=$1", &[&key.id])
            .await
            .is_err(),
        "direct key deletion must retain the tombstone"
    );
    control.revoke_warfare_key(&user(id), key.id).await.unwrap();
    assert!(
        client
            .execute(
                "UPDATE warfare_keys SET revoked_at=NULL WHERE id=$1",
                &[&key.id]
            )
            .await
            .is_err(),
        "revoked keys cannot be restored by SQL"
    );
    client
        .execute("DELETE FROM users WHERE id=$1", &[&id])
        .await
        .unwrap();
    db.drop_db().await;
}
