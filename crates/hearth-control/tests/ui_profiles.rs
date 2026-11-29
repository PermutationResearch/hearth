//! Personal UI revisions through the public API and database contracts.
use crate::common;

use axum::http::StatusCode;
use common::harness::{Harness, ORIGIN};
use hearth_control::ui_profiles::UiProfile;
use serde_json::{Value, json};

fn profile() -> Value {
    json!({
        "schemaVersion":1,"id":"research","name":"Research",
        "layout":{"kind":"row","children":[
            {"kind":"column","children":[
                {"kind":"slot","slot":"conversation","weight":8},
                {"kind":"slot","slot":"composer","weight":2}
            ]},
            {"kind":"tabs","children":[{"kind":"slot","slot":"artifacts"}]}
        ]},
        "appearance":{"palette":"paper","density":"comfortable","replyWidth":720},
        "renderers":{"tool":"compact","messages":"plain","artifact":"panel"}
    })
}

#[test]
fn presentation_configuration_round_trips_without_authority_fields() {
    let original = profile();
    let parsed = UiProfile::try_from(original.clone()).unwrap();
    assert_eq!(parsed.id(), "research");
    assert_eq!(serde_json::to_value(parsed).unwrap(), original);
    let mut injected = profile();
    injected["payments"] = json!({"autoApprove":true});
    assert!(
        UiProfile::try_from(injected).is_err(),
        "a UI import cannot carry payment authority"
    );
}

#[test]
fn required_controls_cannot_be_hidden_in_optional_layout_nodes() {
    let mut hidden = profile();
    hidden["layout"]["children"][0]["kind"] = json!("drawer");
    assert!(
        UiProfile::try_from(hidden).is_err(),
        "conversation/composer cannot live in a drawer"
    );
    let mut duplicate = profile();
    duplicate["layout"]["children"][1]["children"][0]["slot"] = json!("conversation");
    assert!(
        UiProfile::try_from(duplicate).is_err(),
        "a slot cannot render twice"
    );
    let mut unknown = profile();
    unknown["layout"]["children"][1]["children"][0]["slot"] = json!("remote-script");
    assert!(
        UiProfile::try_from(unknown).is_err(),
        "only registered slots are portable"
    );
}

#[tokio::test]
async fn profiles_and_selected_revisions_belong_only_to_the_signed_in_person() {
    let h = Harness::new().await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let (unauthenticated, _, _) = h.call("GET", "/api/v1/ui-profiles", None, None).await;
    assert_eq!(unauthenticated, StatusCode::UNAUTHORIZED);
    let (status, saved, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&alice), Some(profile()))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let selection = json!({"profile_id":"research","revision":saved["revision"]});
    let (status, selected, _) = h
        .call(
            "PUT",
            "/api/v1/me/ui-preferences",
            Some(&alice),
            Some(selection.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    let (_, restored, _) = h
        .call("GET", "/api/v1/me/ui-preferences", Some(&alice), None)
        .await;
    assert_eq!(
        restored, selection,
        "a new view restores the exact revision"
    );
    let (_, own, _) = h
        .call("GET", "/api/v1/ui-profiles", Some(&alice), None)
        .await;
    assert_eq!(own["profiles"], json!([saved.clone()]));
    let (_, others, _) = h.call("GET", "/api/v1/ui-profiles", Some(&bob), None).await;
    assert_eq!(
        others["profiles"],
        json!([]),
        "another person cannot read saved UI data"
    );
    let (status, _, _) = h
        .call(
            "PUT",
            "/api/v1/me/ui-preferences",
            Some(&bob),
            Some(selection),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "another person's revision cannot be selected"
    );
    let (status, _, _) = h
        .call(
            "PUT",
            "/api/v1/me/ui-preferences",
            Some(&alice),
            Some(json!({"profile_id":"different","revision":saved["revision"]})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a revision cannot be relabeled while selecting it"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn revisions_are_immutable_and_builtin_selection_does_not_need_a_revision() {
    let h = Harness::new().await;
    let token = h.login("alice").await;
    let (_, first, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&token), Some(profile()))
        .await;
    let mut changed = profile();
    changed["name"] = json!("Research revised");
    let (status, second, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&token), Some(changed))
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_ne!(
        first["revision"], second["revision"],
        "saving creates a revision rather than replacing it"
    );
    let (_, listed, _) = h
        .call("GET", "/api/v1/ui-profiles", Some(&token), None)
        .await;
    assert_eq!(listed["profiles"].as_array().unwrap().len(), 2);
    let client = h.db.connect().await;
    assert!(
        client
            .execute(
                "UPDATE ui_profile_revisions SET profile_id='rewritten'",
                &[]
            )
            .await
            .is_err(),
        "database rejects revision updates"
    );
    assert!(
        client
            .execute("DELETE FROM ui_profile_revisions", &[])
            .await
            .is_err(),
        "database rejects revision deletion"
    );
    let selection = json!({"profile_id":"workbench","revision":null});
    let (status, selected, _) = h
        .call(
            "PUT",
            "/api/v1/me/ui-preferences",
            Some(&token),
            Some(selection.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected, selection);
    let (status, _, _) = h
        .call(
            "PUT",
            "/api/v1/me/ui-preferences",
            Some(&token),
            Some(json!({"profile_id":"research","revision":null})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "custom profiles require an exact revision"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn browser_profile_mutations_keep_existing_origin_and_csrf_checks() {
    let h = Harness::new().await;
    let (_, cookie, _) = h.web_login("alice", "/chat").await;
    let cookie = cookie.split(';').next().unwrap();
    let (status, _, _) = h
        .send(
            "POST",
            "/api/v1/ui-profiles",
            &[("cookie", cookie), ("origin", ORIGIN)],
            Some(profile()),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "missing CSRF token cannot save a profile"
    );
    let token = h.login("alice").await;
    let (_, listed, _) = h
        .call("GET", "/api/v1/ui-profiles", Some(&token), None)
        .await;
    assert_eq!(
        listed["profiles"],
        json!([]),
        "refused mutation created no profile"
    );
    let mut malformed = profile();
    malformed["layout"] = json!({"kind":"slot","slot":"conversation"});
    let (status, _, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&token), Some(malformed))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    h.db.drop_db().await;
}

#[tokio::test]
async fn populated_pre_feature_database_preserves_login_and_accepts_new_routes_after_upgrade() {
    use std::time::Duration;

    use hearth_control::db;
    use hearth_control::models::Models;
    use hearth_control::threads::Threads;

    let previous: Vec<db::Migration> = db::MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= 51)
        .map(|migration| db::Migration {
            version: migration.version,
            name: migration.name,
            sql: migration.sql,
        })
        .collect();
    let database = common::TestDb::with_migrations(&previous).await;
    let h = Harness::attach(&database.url, |pool| {
        Threads::new(pool, Models::default(), Duration::from_secs(30))
    })
    .await;
    let token = h.login("alice").await;
    let (status, before, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{before}");

    let (mut owner, connection) = tokio_postgres::connect(&database.url, tokio_postgres::NoTls)
        .await
        .unwrap();
    let connection = tokio::spawn(connection);
    db::migrate(&mut owner).await.unwrap();
    drop(owner);
    connection.await.unwrap().unwrap();

    let (status, saved, _) = h
        .call("POST", "/api/v1/ui-profiles", Some(&token), Some(profile()))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, after, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(
        after, before,
        "an existing authenticated identity survives migration"
    );
    let (status, wallets, _) = h.call("GET", "/api/v1/wallets", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{wallets}");
    assert_eq!(wallets, json!({"available":false,"wallets":[]}));
    drop(h);
    database.drop_db().await;
}
