//! Allowing a refused name (docs/plans/guest-egress.md, E-11): a team member
//! asks about a name their machine was refused, only an instance admin decides,
//! and Postgres stays the truth for what the host holds. Real PostgreSQL; the
//! host's replies are given, so each call is exact.
use crate::common;

use common::World;
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::registry::{self, Host};
use hearth_control::service::NewMachine;
use hearth_control::service::egress::{allow_states, names_digest};
use serde_json::{Value, json};
use uuid::Uuid;

const DAY: &str = "egress-2026-11-03.jsonl";

async fn machine(w: &World) -> (Uuid, String, Host) {
    let made = w
        .control
        .create_machine(
            &w.alice,
            "acme",
            &NewMachine {
                name: "dev".into(),
                image: "ubuntu".into(),
                vcpus: 2,
                mem_mib: 256,
                disk_gib: None,
                region: None,
            },
        )
        .await
        .unwrap();
    let client = w.db.connect().await;
    let host = registry::host_by_id(&client, made.host_id)
        .await
        .unwrap()
        .unwrap();
    (made.id, made.host_machine_name, host)
}

/// `dev` has been refused `name`, as ingest stores it.
async fn refused(w: &World, machine: Uuid, host: Uuid, name: &str) {
    w.db.connect()
        .await
        .execute(
            "INSERT INTO egress_requests (host_id, slot, machine_id, at, kind, method, host, port,
                 status, bytes_up, bytes_down, ms, denied_reason, file_identity, byte_offset)
             VALUES ($1, 7, $2, clock_timestamp(), 'request', 'CONNECT', $3, 443, 403, 0, 0, 0,
                 'allowlist', 'id', (SELECT count(*) FROM egress_requests))",
            &[&host, &machine, &name],
        )
        .await
        .unwrap();
}

/// What the operator's host was last told.
fn last_push(w: &World) -> Option<Value> {
    w.control
        .rpc()
        .calls()
        .into_iter()
        .rfind(|call| call["op"] == "egress_allow")
}

/// The host answers a push the way an opted-in host does.
fn accepts(w: &World, names: &[&str]) {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    w.control.rpc().reply_next(json!({
        "enabled": true, "digest": names_digest(&names), "count": names.len()
    }));
}

async fn count(w: &World, sql: &str) -> i64 {
    w.db.connect()
        .await
        .query_one(sql, &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn a_refused_name_can_be_asked_for_and_an_admins_yes_reaches_the_host() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "Api.Example.com").await;

    let asked = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "API.example.com.")
        .await
        .unwrap();
    assert_eq!(asked.name, "api.example.com");
    assert_eq!(asked.state, "pending");
    assert!(
        last_push(&w).is_none(),
        "asking changes nothing on the host"
    );

    accepts(&w, &["api.example.com"]);
    let decided = w
        .control
        .decide_allow(&Principal::LocalAdmin, asked.id, true)
        .await
        .unwrap();
    assert_eq!(decided.state, "allowed");
    assert!(decided.applied, "{decided:?}");
    assert_eq!(
        last_push(&w).unwrap()["names"],
        json!(["api.example.com"]),
        "the whole list goes to the host"
    );
    let client = w.db.connect().await;
    let states = allow_states(&client, id, host.id).await.unwrap();
    assert_eq!(states["api.example.com"], "allowed");
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action = 'egress.allow.requested'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action = 'egress.allow.approved'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn only_a_name_this_machine_was_refused_can_be_asked_for() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "api.example.com").await;
    let asked = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "never-refused.example.com")
        .await;
    assert!(matches!(asked, Err(Error::NotFound(_))), "{asked:?}");
    for not_one_name in ["*.example.com", "93.184.216.34", "example"] {
        let asked = w
            .control
            .ask_to_allow(&w.alice, "acme", "dev", not_one_name)
            .await;
        assert!(
            matches!(asked, Err(Error::Invalid(_))),
            "{not_one_name}: {asked:?}"
        );
    }
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_allow_requests").await,
        0
    );
}

#[tokio::test]
async fn someone_who_may_not_view_the_machine_cannot_ask() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "api.example.com").await;
    let outsider = Principal::User {
        id: Uuid::new_v4(),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let asked = w
        .control
        .ask_to_allow(&outsider, "acme", "dev", "api.example.com")
        .await;
    assert!(asked.is_err(), "{asked:?}");
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_allow_requests").await,
        0
    );
}

#[tokio::test]
async fn only_an_instance_admin_decides_or_removes() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "api.example.com").await;
    let asked = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "api.example.com")
        .await
        .unwrap();
    // Alice owns the team and the machine; the allowlist is still not hers.
    let decided = w.control.decide_allow(&w.alice, asked.id, true).await;
    assert!(matches!(decided, Err(Error::Denied(_))), "{decided:?}");
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_allowed_names").await,
        0
    );
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM egress_allow_requests WHERE state = 'pending'"
        )
        .await,
        1
    );
    assert!(last_push(&w).is_none());
    let overview = w.control.allow_overview(&w.alice).await;
    assert!(matches!(overview, Err(Error::Denied(_))));
    let removed = w
        .control
        .remove_allowed(&w.alice, host.id, "api.example.com")
        .await;
    assert!(matches!(removed, Err(Error::Denied(_))), "{removed:?}");
}

#[tokio::test]
async fn a_no_changes_nothing_on_the_host_and_can_be_asked_again() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "api.example.com").await;
    let first = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "api.example.com")
        .await
        .unwrap();
    let again = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "api.example.com")
        .await
        .unwrap();
    assert_eq!(first.id, again.id, "one open question per name per host");
    let no = w
        .control
        .decide_allow(&Principal::LocalAdmin, first.id, false)
        .await
        .unwrap();
    assert_eq!(no.state, "refused");
    assert!(last_push(&w).is_none());
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_allowed_names").await,
        0
    );
    let twice = w
        .control
        .decide_allow(&Principal::LocalAdmin, first.id, true)
        .await;
    assert!(matches!(twice, Err(Error::Conflict(_))), "{twice:?}");
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_allowed_names").await,
        0
    );
    let later = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "api.example.com")
        .await
        .unwrap();
    assert_ne!(later.id, first.id);
}

#[tokio::test]
async fn removing_a_name_sends_the_shorter_list_and_it_can_be_asked_for_again() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    for name in ["a.example.com", "b.example.com"] {
        refused(&w, id, host.id, name).await;
        let asked = w
            .control
            .ask_to_allow(&w.alice, "acme", "dev", name)
            .await
            .unwrap();
        w.control
            .decide_allow(&Principal::LocalAdmin, asked.id, true)
            .await
            .unwrap();
    }
    accepts(&w, &["b.example.com"]);
    let removed = w
        .control
        .remove_allowed(&Principal::LocalAdmin, host.id, "a.example.com")
        .await
        .unwrap();
    assert!(removed.applied, "{removed:?}");
    assert_eq!(last_push(&w).unwrap()["names"], json!(["b.example.com"]));
    let client = w.db.connect().await;
    let states = allow_states(&client, id, host.id).await.unwrap();
    assert!(!states.contains_key("a.example.com"), "{states:?}");
    assert_eq!(states["b.example.com"], "allowed");
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM audit_events WHERE action = 'egress.allow.removed'"
        )
        .await,
        1
    );
    assert!(
        w.control
            .remove_allowed(&Principal::LocalAdmin, host.id, "a.example.com")
            .await
            .is_err(),
        "it is already gone"
    );
    w.control
        .ask_to_allow(&w.alice, "acme", "dev", "a.example.com")
        .await
        .expect("a removed name can be asked for again");
}

#[tokio::test]
async fn a_host_that_was_down_at_the_decision_catches_up_on_the_next_tick() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    refused(&w, id, host.id, "api.example.com").await;
    let asked = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "api.example.com")
        .await
        .unwrap();
    w.control
        .rpc()
        .fail_on_op("egress_allow", "the host is down");
    let decided = w
        .control
        .decide_allow(&Principal::LocalAdmin, asked.id, true)
        .await
        .unwrap();
    assert_eq!(decided.state, "allowed", "the decision stands");
    assert!(!decided.applied, "and says the host does not have it yet");
    w.control.rpc().clear_failures();

    // The next log read reports a copy that differs from the truth.
    w.control.rpc().clear();
    let read = json!({"enabled": true, "file": DAY, "identity": "id", "next": 0, "lines": [],
                      "next_file": null, "more": false, "slots": {"7": name},
                      "allow_digest": names_digest(&[])});
    w.control.rpc().reply_next(read);
    accepts_after(&w, &["api.example.com"]);
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(
        last_push(&w).unwrap()["names"],
        json!(["api.example.com"]),
        "{:?}",
        w.control.rpc().ops()
    );

    // Once the copies agree nothing more is sent.
    w.control.rpc().clear();
    let names = ["api.example.com".to_owned()];
    w.control.rpc().reply_next(json!({
        "enabled": true, "file": DAY, "identity": "id", "next": 0, "lines": [],
        "next_file": null, "more": false, "slots": {"7": name},
        "allow_digest": names_digest(&names)
    }));
    w.control.ingest_egress(&host).await.unwrap();
    assert!(last_push(&w).is_none(), "{:?}", w.control.rpc().ops());
}

fn accepts_after(w: &World, names: &[&str]) {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    w.control.rpc().then_reply(json!({
        "enabled": true, "digest": names_digest(&names), "count": names.len()
    }));
}

#[tokio::test]
async fn a_host_whose_copy_cannot_be_read_gets_the_list_again() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    w.control.rpc().clear();
    w.control
        .rpc()
        .reply_next(json!({"enabled": true, "file": null, "identity": null,
                                      "allow_digest": null}));
    accepts_after(&w, &[]);
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(last_push(&w).unwrap()["names"], json!([]));
}

#[tokio::test]
async fn a_host_without_egress_is_sent_nothing() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    w.control.rpc().reply_next(json!({"enabled": false}));
    w.control.ingest_egress(&host).await.unwrap();
    assert!(last_push(&w).is_none());
}

#[tokio::test]
async fn the_operators_page_lists_open_questions_and_allowed_names() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    for name in ["open.example.com", "done.example.com"] {
        refused(&w, id, host.id, name).await;
    }
    w.control
        .ask_to_allow(&w.alice, "acme", "dev", "open.example.com")
        .await
        .unwrap();
    let done = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "done.example.com")
        .await
        .unwrap();
    w.control
        .decide_allow(&Principal::LocalAdmin, done.id, true)
        .await
        .unwrap();
    let page = w
        .control
        .allow_overview(&Principal::LocalAdmin)
        .await
        .unwrap();
    assert_eq!(page.pending.len(), 1, "{page:?}");
    assert_eq!(page.pending[0].name, "open.example.com");
    assert_eq!(page.pending[0].team, "acme");
    assert_eq!(page.pending[0].machine.as_deref(), Some("dev"));
    assert_eq!(page.pending[0].host, host.name);
    assert_eq!(page.allowed.len(), 1);
    assert_eq!(page.allowed[0].name, "done.example.com");
}

#[tokio::test]
async fn a_machine_sees_only_where_the_names_it_was_refused_stand() {
    let w = World::new().await;
    let (id, _, host) = machine(&w).await;
    refused(&w, id, host.id, "mine.example.com").await;
    let mine = w
        .control
        .ask_to_allow(&w.alice, "acme", "dev", "mine.example.com")
        .await
        .unwrap();
    // Another team's machine on the same host, with a question and an approval.
    let other_machine = Uuid::new_v4();
    let client = w.db.connect().await;
    refused(&w, other_machine, host.id, "theirs.example.com").await;
    client
        .execute(
            "INSERT INTO egress_allow_requests (id, host_id, team_id, machine_id, name)
             VALUES ($1, $2, $3, $4, 'theirs.example.com')",
            &[&Uuid::new_v4(), &host.id, &w.team.id, &other_machine],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO egress_allowed_names (host_id, name) VALUES ($1, 'approved-for-them.example.com')",
            &[&host.id],
        )
        .await
        .unwrap();
    let states = allow_states(&client, id, host.id).await.unwrap();
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(states["mine.example.com"], "pending");
    assert_eq!(mine.state, "pending");
}
