//! Private image templates (service/templates.rs; docs/plans/nix-grpc-builds.md
//! section 4). A host's materialized image belongs to the one team an
//! instance admin gave it to as a template: only that team lists it and
//! creates machines from it, by the template's name, on the hosts where it is
//! ready. To everyone else, its image on the host does not exist: it is not
//! listed, not placed, and refused by name exactly as a missing image is.
use crate::common;

use axum::http::StatusCode;
use common::harness::Harness;
use common::{TempDir, TestDb};
use hearth_control::db::{MIGRATIONS, migrate_with};
use hearth_control::principal::Principal;
use hearth_control::service::HostEnrollment;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An ext4 filesystem as far as its superblock magic goes.
fn ext4() -> Vec<u8> {
    let mut bytes = vec![0u8; 4096];
    bytes[1080] = 0x53;
    bytes[1081] = 0xEF;
    bytes
}

/// An x86_64 ELF kernel header (the fake host's system).
fn kernel() -> Vec<u8> {
    let mut bytes = vec![0u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
    bytes
}

/// Stage and materialize image `name` on the harness's host, as its
/// operator would; `build` tells builds apart. The artifact id.
fn materialize(h: &Harness, name: &str, build: char) -> String {
    let dir = TempDir::new();
    std::fs::write(dir.0.join("rootfs.ext4"), ext4()).unwrap();
    std::fs::write(dir.0.join("vmlinux"), kernel()).unwrap();
    let manifest = json!({
        "version": 1,
        "image": {"name": name, "os": "nixos", "size_gib": 2},
        "system": "x86_64-linux",
        "rootfs": {"file": "rootfs.ext4", "format": "ext4", "sha256": sha(&ext4())},
        "kernel": {"file": "vmlinux", "sha256": sha(&kernel())},
        "provenance": {
            "source_revision": build.to_string().repeat(40),
            "guest_lock_sha256": "b".repeat(64),
        },
    });
    let bytes = serde_json::to_vec(&manifest).unwrap();
    std::fs::write(dir.0.join("manifest.json"), &bytes).unwrap();
    let host = h.app.control.rpc().host();
    let id = host.stage_image(&dir.0).unwrap();
    host.sys().fail_next(
        &format!("zfs list -H -o name tank/images/{name}"),
        "dataset does not exist",
        1,
    );
    host.materialize(&id, &sha(&bytes)).unwrap();
    id
}

/// Teams acme (alice) and other (bob), and the instance admin.
struct World {
    h: Harness,
    admin: String,
    alice: String,
    bob: String,
}

async fn world() -> World {
    let h = Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    for (slug, member) in [("acme", "alice"), ("other", "bob")] {
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&admin),
                Some(json!({"slug": slug, "name": slug})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body, _) = h
            .call(
                "POST",
                &format!("/api/v1/teams/{slug}/members"),
                Some(&admin),
                Some(json!({"email": format!("{member}@example.test"), "role": "member"})),
            )
            .await;
        assert!(status.is_success(), "{body}");
    }
    World {
        h,
        admin,
        alice,
        bob,
    }
}

impl World {
    async fn call(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, body, _) = self.h.call(method, uri, Some(token), body).await;
        (status, body)
    }

    async fn give(
        &self,
        team: &str,
        name: &str,
        host: &str,
        artifact: &str,
    ) -> (StatusCode, Value) {
        self.call(
            &self.admin,
            "POST",
            &format!("/api/v1/teams/{team}/templates"),
            Some(json!({"name": name, "host": host, "artifact": artifact})),
        )
        .await
    }

    async fn create(&self, token: &str, team: &str, body: Value) -> (StatusCode, Value) {
        self.call(
            token,
            "POST",
            &format!("/api/v1/teams/{team}/machines"),
            Some(body),
        )
        .await
    }

    async fn image_names(&self, token: &str) -> Vec<String> {
        let (status, body) = self.call(token, "GET", "/api/v1/images", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn creates(&self) -> Vec<Value> {
        self.h
            .app
            .control
            .rpc()
            .calls()
            .into_iter()
            .filter(|c| c["op"] == "create")
            .collect()
    }
}

#[tokio::test]
async fn only_its_team_lists_a_template_and_creates_machines_from_it() {
    let w = world().await;
    let artifact = materialize(&w.h, "build", 'a');
    for token in [&w.alice, &w.bob] {
        assert_eq!(
            w.image_names(token).await,
            ["ubuntu"],
            "a private image is not listed"
        );
    }

    // Only an instance admin gives a host's image to a team.
    let body = json!({"name": "base", "host": "h1", "artifact": artifact});
    let (status, _) = w
        .call(&w.alice, "POST", "/api/v1/teams/acme/templates", Some(body))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, template) = w.give("acme", "base", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CREATED, "{template}");
    assert_eq!(template["hosts"][0]["host"], "h1");
    assert_eq!(template["hosts"][0]["image"], "build");
    assert_eq!(template["provenance"]["source_revision"], "a".repeat(40));

    let (status, listed) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/templates", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["name"], "base");
    let (status, _) = w
        .call(&w.bob, "GET", "/api/v1/teams/acme/templates", None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "another team's templates");
    let (status, theirs) = w
        .call(&w.bob, "GET", "/api/v1/teams/other/templates", None)
        .await;
    assert_eq!((status, theirs), (StatusCode::OK, json!([])));

    // Another team has no template of that name, and may not create in acme.
    let (status, body) = w
        .create(&w.bob, "other", json!({"name": "m1", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = w
        .create(&w.bob, "acme", json!({"name": "m1", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(w.creates().is_empty(), "no host was asked");

    let (status, machine) = w
        .create(&w.alice, "acme", json!({"name": "dev", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");
    let creates = w.creates();
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert_eq!(creates[0]["image"], "build");
    assert_eq!(creates[0]["artifact"], json!(artifact));
    assert_eq!(w.image_names(&w.alice).await, ["ubuntu"]);

    let (status, body) = w
        .create(
            &w.alice,
            "acme",
            json!({"name": "x", "image": "ubuntu", "template": "base"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// Guessing a private image's name on the host gets what a name no host has
/// gets, before and after the host's image list is checked, for its own team
/// as for another.
#[tokio::test]
async fn a_private_image_by_name_is_refused_exactly_as_a_missing_one() {
    let w = world().await;
    let artifact = materialize(&w.h, "build", 'a');
    let (status, body) = w.give("acme", "base", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let mut n = 0;
    for checked in [false, true] {
        if checked {
            w.h.app
                .control
                .check_host(&Principal::LocalAdmin, "h1")
                .await
                .unwrap();
            let listed: Vec<String> =
                w.h.db
                    .connect()
                    .await
                    .query_one("SELECT images FROM hosts WHERE name = 'h1'", &[])
                    .await
                    .unwrap()
                    .get(0);
            assert_eq!(listed, ["ubuntu"], "a host check lists public images only");
        }
        for (token, team) in [(&w.alice, "acme"), (&w.bob, "other")] {
            let mut answer = |image: &str| {
                n += 1;
                w.create(
                    token,
                    team,
                    json!({"name": format!("m{n}"), "image": image}),
                )
            };
            let (private_status, private) = answer("build").await;
            let (missing_status, missing) = answer("never-imported").await;
            assert_ne!(private_status, StatusCode::CREATED, "{private}");
            assert_eq!(
                (
                    private_status,
                    private.to_string().replace("build", "never-imported")
                ),
                (missing_status, missing.to_string()),
                "checked: {checked}, team {team}"
            );
        }
    }
    assert!(
        w.creates().iter().all(|c| c.get("artifact").is_none()),
        "no create named the artifact: {:?}",
        w.creates()
    );
    let host_machines = w.h.app.control.rpc().host_machines();
    assert!(host_machines.is_empty(), "{host_machines:?}");
}

#[tokio::test]
async fn a_template_is_placed_only_where_its_build_is_ready() {
    let w = world().await;
    w.h.app
        .control
        .enroll_host(
            &Principal::LocalAdmin,
            &HostEnrollment {
                name: "h2".into(),
                ssh_user: "root".into(),
                ssh_address: "127.0.0.2".into(),
                ssh_port: 22,
                ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests2222222222"
                    .into(),
                region: "local".into(),
                arch: "aarch64".into(),
            },
        )
        .await
        .unwrap();
    let artifact = materialize(&w.h, "build", 'a');
    let (status, body) = w.give("acme", "base", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // With h1 cordoned, the template has nowhere to go though h2 has room.
    w.h.db
        .connect()
        .await
        .execute(
            "UPDATE hosts SET schedulable = false WHERE name = 'h1'",
            &[],
        )
        .await
        .unwrap();
    let (status, body) = w
        .create(&w.alice, "acme", json!({"name": "t1", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = w
        .create(&w.alice, "acme", json!({"name": "u1", "image": "ubuntu"}))
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a public image goes to h2: {body}"
    );

    // Another host joins only with the same build.
    let other_build = materialize(&w.h, "build-two", 'c');
    let hosts_uri = "/api/v1/teams/acme/templates/base/hosts/h2";
    let (status, body) = w
        .call(
            &w.admin,
            "PUT",
            hosts_uri,
            Some(json!({"artifact": other_build})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("another build"), "{body}");
    let (status, _) = w
        .call(
            &w.alice,
            "PUT",
            hosts_uri,
            Some(json!({"artifact": artifact})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = w
        .call(
            &w.admin,
            "PUT",
            "/api/v1/teams/other/templates/base/hosts/h2",
            Some(json!({"artifact": artifact})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, template) = w
        .call(
            &w.admin,
            "PUT",
            hosts_uri,
            Some(json!({"artifact": artifact})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{template}");
    let hosts: Vec<&Value> = template["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| &h["host"])
        .collect();
    assert_eq!(hosts, [&json!("h1"), &json!("h2")]);
    let (status, machine) = w
        .create(&w.alice, "acme", json!({"name": "t2", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");

    // One artifact on a host is one template.
    let (status, body) = w
        .call(
            &w.admin,
            "PUT",
            hosts_uri,
            Some(json!({"artifact": artifact})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = w.give("other", "copy", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = w.give("acme", "base", "h1", &other_build).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a team's template names are unique: {body}"
    );
}

/// Retiring a template stops new machines from it; the ones made from it
/// stay, and its artifact may be given again.
#[tokio::test]
async fn a_retired_template_makes_no_new_machines_and_leaves_the_old_ones() {
    let w = world().await;
    let artifact = materialize(&w.h, "build", 'a');
    let (status, body) = w.give("acme", "base", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, machine) = w
        .create(&w.alice, "acme", json!({"name": "dev", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");

    let uri = "/api/v1/teams/acme/templates/base";
    let (status, _) = w.call(&w.alice, "DELETE", uri, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a member does not retire one"
    );
    let (status, body) = w.call(&w.admin, "DELETE", uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = w.call(&w.admin, "DELETE", uri, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (_, listed) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/templates", None)
        .await;
    assert_eq!(listed, json!([]));
    let (status, body) = w
        .create(
            &w.alice,
            "acme",
            json!({"name": "dev2", "template": "base"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/machines/dev", None)
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the machine made from it stays: {body}"
    );
    let (status, body) = w.give("other", "rebuilt", "h1", &artifact).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "its artifact is free again: {body}"
    );
}

/// A template comes off a host when an instance admin drops it there, or
/// when a host check finds the host no longer holds its image. Ready
/// nowhere, it makes no machine, and says why.
#[tokio::test]
async fn a_template_comes_off_a_host_dropped_or_no_longer_holding_it() {
    let w = world().await;
    w.h.app
        .control
        .enroll_host(
            &Principal::LocalAdmin,
            &HostEnrollment {
                name: "h2".into(),
                ssh_user: "root".into(),
                ssh_address: "127.0.0.2".into(),
                ssh_port: 22,
                ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests2222222222"
                    .into(),
                region: "local".into(),
                arch: "aarch64".into(),
            },
        )
        .await
        .unwrap();
    let artifact = materialize(&w.h, "build", 'a');
    let (status, body) = w.give("acme", "base", "h1", &artifact).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let on_h2 = "/api/v1/teams/acme/templates/base/hosts/h2";
    let (status, body) = w
        .call(&w.admin, "PUT", on_h2, Some(json!({"artifact": artifact})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _) = w.call(&w.alice, "DELETE", on_h2, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, template) = w.call(&w.admin, "DELETE", on_h2, None).await;
    assert_eq!(status, StatusCode::OK, "{template}");
    assert_eq!(template["hosts"].as_array().unwrap().len(), 1, "{template}");
    let (status, body) = w.call(&w.admin, "DELETE", on_h2, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // A check of a host that still holds the image changes nothing.
    let checked =
        w.h.app
            .control
            .check_host(&Principal::LocalAdmin, "h1")
            .await
            .unwrap();
    assert_eq!(checked["dropped_templates"], json!([]));
    // The image goes from the host (the operator removed it).
    let record = w.h.app.control.rpc().host().layout().image_json("build");
    std::fs::remove_file(record).unwrap();
    let checked =
        w.h.app
            .control
            .check_host(&Principal::LocalAdmin, "h1")
            .await
            .unwrap();
    let dropped = checked["dropped_templates"].as_array().unwrap();
    assert_eq!(dropped.len(), 1, "{checked}");
    assert_eq!(dropped[0]["template"], "base");
    let audited: i64 = w
        .h
        .db
        .connect()
        .await
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action = 'image.template' AND detail ? 'dropped'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 2, "the admin's drop and the check's");

    let (_, listed) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/templates", None)
        .await;
    assert_eq!(listed[0]["hosts"], json!([]), "{listed}");
    let (status, body) = w
        .create(&w.alice, "acme", json!({"name": "t1", "template": "base"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("not ready on any host"), "{body}");
}

/// A host's receipt is taken only when it is about the artifact asked for.
#[tokio::test]
async fn a_receipt_about_another_artifact_is_not_taken() {
    let w = world().await;
    let artifact = materialize(&w.h, "build", 'a');
    let receipt = w.h.app.control.rpc().host().receipt(&artifact).unwrap();
    w.h.app
        .control
        .rpc()
        .reply_next(serde_json::to_value(receipt).unwrap());
    let (status, body) = w.give("acme", "base", "h1", &"f".repeat(32)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(
        body.to_string()
            .contains("answered no receipt for artifact"),
        "{body}"
    );
    let (_, listed) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/templates", None)
        .await;
    assert_eq!(listed, json!([]));
}

/// The tables' rules, on a database migrated from scratch and on one that
/// held data before migration 35.
#[tokio::test]
async fn the_template_tables_hold_on_a_fresh_and_an_upgraded_database() {
    let before = MIGRATIONS
        .iter()
        .position(|m| m.version == 35)
        .expect("migration 35");
    let upgraded = TestDb::with_migrations(&MIGRATIONS[..before]).await;
    let mut client = upgraded.connect().await;
    let (team, host) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&client, team, host).await;
    migrate_with(&mut client, MIGRATIONS).await.unwrap();
    let slug: String = client
        .query_one("SELECT slug FROM teams WHERE id = $1", &[&team])
        .await
        .unwrap()
        .get(0);
    assert_eq!(slug, "acme", "data from before migration 35 is kept");
    rules_hold(&client, team, host).await;
    upgraded.drop_db().await;

    let fresh = TestDb::new().await;
    let client = fresh.connect().await;
    let (team, host) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&client, team, host).await;
    rules_hold(&client, team, host).await;
    fresh.drop_db().await;
}

async fn seed(client: &tokio_postgres::Client, team: Uuid, host: Uuid) {
    client
        .execute(
            "INSERT INTO teams (id, slug, name) VALUES ($1, 'acme', 'Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO hosts (id, name, ssh_user, ssh_address, ssh_port, ssh_host_key, region, arch)
             VALUES ($1, 'h1', 'root', '127.0.0.1', 22, 'ssh-ed25519 AAAA', 'local', 'x86_64')",
            &[&host],
        )
        .await
        .unwrap();
}

async fn rules_hold(client: &tokio_postgres::Client, team: Uuid, host: Uuid) {
    let template = |name: &str, manifest: &str, os: &str| {
        format!(
            "INSERT INTO image_templates (id, team_id, name, manifest_sha256, os, size_gib, system, provenance)
             VALUES ('{}', '{team}', '{name}', '{manifest}', '{os}', 2, 'x86_64-linux', '{{}}')",
            Uuid::new_v4()
        )
    };
    let good = "a".repeat(64);
    client
        .batch_execute(&template("base", &good, "nixos"))
        .await
        .unwrap();
    let id: Uuid = client
        .query_one("SELECT id FROM image_templates WHERE name = 'base'", &[])
        .await
        .unwrap()
        .get(0);
    let on_host = |artifact: &str| {
        format!(
            "INSERT INTO template_hosts (host_id, artifact, template_id, host_image, receipt)
             VALUES ('{host}', '{artifact}', '{id}', 'build', '{{}}')"
        )
    };
    client
        .batch_execute(&on_host(&"0".repeat(32)))
        .await
        .unwrap();
    // A second team whose template is on no host: only the team's own rule
    // keeps it from being removed with its template.
    let beta = Uuid::new_v4();
    client
        .batch_execute(&format!(
            "INSERT INTO teams (id, slug, name) VALUES ('{beta}', 'beta', 'Beta');
             INSERT INTO image_templates (id, team_id, name, manifest_sha256, os, size_gib, system, provenance)
             VALUES ('{}', '{beta}', 'base', '{good}', 'nixos', 2, 'x86_64-linux', '{{}}')",
            Uuid::new_v4()
        ))
        .await
        .unwrap();
    let refused = [
        (
            "a second template of one name",
            template("base", &good, "nixos"),
        ),
        (
            "a manifest that is not a digest",
            template("other", "abc", "nixos"),
        ),
        ("an unknown os", template("other", &good, "windows")),
        (
            "a second receipt for one host and artifact",
            on_host(&"0".repeat(32)),
        ),
        ("a template twice on one host", on_host(&"1".repeat(32))),
        ("an artifact that is not an id", on_host("not-hex")),
        (
            "removing a team whose template is on a host",
            format!("DELETE FROM teams WHERE id = '{team}'"),
        ),
        (
            "removing a team that has a template",
            format!("DELETE FROM teams WHERE id = '{beta}'"),
        ),
        (
            "removing a host a template is on",
            format!("DELETE FROM hosts WHERE id = '{host}'"),
        ),
    ];
    for (what, sql) in refused {
        assert!(
            client.batch_execute(&sql).await.is_err(),
            "{what} was allowed"
        );
    }
}
