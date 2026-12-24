//! A host's egress request log into PostgreSQL (docs/plans/guest-egress.md,
//! PR 2c). Real PostgreSQL; the host's replies are given, so each read is exact.
use crate::common;

use common::World;
use hearth_control::registry::{self, Host};
use hearth_control::service::NewMachine;
use hearth_control::service::egress::{names_digest, recent_outbound};
use serde_json::{Value, json};
use uuid::Uuid;

const DAY1: &str = "egress-2026-11-03.jsonl";
const DAY2: &str = "egress-2026-11-04.jsonl";
/// After any machine a test makes; a line older than its machine has no owner.
const AT: &str = "2099-11-03T12:00:00.000Z";

/// Alice's machine `dev`: its id, its name on the host, and its host.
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

fn request(host: &str, port: u16, status: u16, denied: Option<&str>) -> String {
    let mut row = json!({"at": AT, "slot": 7, "method": "CONNECT", "host": host, "port": port,
                         "status": status, "up": 10, "down": 20, "ms": 3});
    if let Some(reason) = denied {
        row["denied"] = json!(reason);
    }
    row.to_string()
}

/// A host's reply: `lines` from offset `from` in `file`, 100 bytes apart.
fn read(file: &str, identity: &str, name: &str, from: i64, lines: &[String]) -> Value {
    let carried: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, text)| json!({"offset": from + 100 * i as i64, "text": text}))
        .collect();
    json!({"enabled": true, "file": file, "identity": identity,
           "next": from + 100 * lines.len() as i64, "lines": carried,
           "next_file": null, "more": false, "slots": {"7": name},
           "allow_digest": names_digest(&[])})
}

async fn count(w: &World, sql: &str) -> i64 {
    w.db.connect()
        .await
        .query_one(sql, &[])
        .await
        .unwrap()
        .get(0)
}

async fn rows(w: &World) -> i64 {
    count(w, "SELECT count(*) FROM egress_requests").await
}

async fn denied_events(w: &World) -> i64 {
    count(
        w,
        "SELECT count(*) FROM audit_events WHERE action = 'egress.denied'",
    )
    .await
}

async fn papercuts(w: &World) -> i64 {
    count(w, "SELECT count(*) FROM papercuts WHERE kind = 'egress'").await
}

#[tokio::test]
async fn a_read_stores_each_line_under_its_machine_and_person_and_moves_the_cursor() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            request("github.com", 443, 200, None),
            json!({"at": AT, "kind": "dns", "slot": 7, "transport": "udp",
                   "name": "crates.io", "status": 0, "ms": 2})
            .to_string(),
        ],
    ));
    let done = w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(done.rows, 2, "{done:?}");

    let client = w.db.connect().await;
    let row = client
        .query_one(
            "SELECT machine_id, team_id, person_id, method, host, port, status, bytes_up, bytes_down
               FROM egress_requests WHERE kind = 'request'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, Option<Uuid>>(0), Some(id));
    assert_eq!(row.get::<_, Option<Uuid>>(1), Some(w.team.id));
    assert!(
        row.get::<_, Option<Uuid>>(2).is_some(),
        "the machine's creator"
    );
    assert_eq!(row.get::<_, String>(3), "CONNECT");
    assert_eq!(row.get::<_, String>(4), "github.com");
    assert_eq!(row.get::<_, i32>(5), 443);
    assert_eq!((row.get::<_, i64>(7), row.get::<_, i64>(8)), (10, 20));
    let dns = client
        .query_one(
            "SELECT method, host, port FROM egress_requests WHERE kind = 'dns'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(dns.get::<_, String>(0), "udp");
    assert_eq!(dns.get::<_, String>(1), "crates.io");
    assert_eq!(dns.get::<_, i32>(2), 53);

    // The next tick asks from where this one stopped.
    w.control.rpc().clear();
    w.control
        .rpc()
        .reply_next(read(DAY1, "id-1", &name, 200, &[]));
    w.control.ingest_egress(&host).await.unwrap();
    let asked = &w.control.rpc().calls()[0];
    assert_eq!(asked["op"], "egress_log");
    assert_eq!(asked["file"], DAY1);
    assert_eq!(asked["from"], 200);
}

#[tokio::test]
async fn a_re_read_stores_nothing_twice_and_repeats_no_event() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    let lines = [
        request("github.com", 443, 200, None),
        request("example.com", 443, 403, Some("allowlist")),
    ];
    for _ in 0..2 {
        w.control
            .rpc()
            .reply_next(read(DAY1, "id-1", &name, 0, &lines));
        w.control.ingest_egress(&host).await.unwrap();
        // As if the cursor's commit had been lost: the same lines come again.
        w.db.connect()
            .await
            .execute("DELETE FROM egress_log_cursors", &[])
            .await
            .unwrap();
    }
    assert_eq!(rows(&w).await, 2);
    assert_eq!(denied_events(&w).await, 1, "one audit row, not two");
    assert_eq!(
        count(
            &w,
            "SELECT occurrences::bigint FROM papercuts WHERE kind = 'egress'"
        )
        .await,
        1,
        "one sighting, not two"
    );
}

/// The failure comes after the cursor is written, while the read's events are
/// recorded: a cursor outside the transaction would stay moved, and the rows
/// that rolled back would never be read again.
#[tokio::test]
async fn rows_and_the_cursor_commit_together() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.db.connect()
        .await
        .batch_execute(
            "CREATE FUNCTION refuse_sighting() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'boom'; END $$;
             CREATE TRIGGER refuse_sighting BEFORE INSERT ON papercuts
               FOR EACH ROW EXECUTE FUNCTION refuse_sighting();",
        )
        .await
        .unwrap();
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            request("github.com", 443, 200, None),
            request("example.com", 443, 403, Some("allowlist")),
        ],
    ));
    assert!(w.control.ingest_egress(&host).await.is_err());
    assert_eq!(rows(&w).await, 0, "the lines rolled back with the event");
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_log_cursors").await,
        0,
        "the cursor did not move past lines that were not stored"
    );
}

#[tokio::test]
async fn a_refused_name_is_journaled_and_becomes_a_papercut_naming_the_config_file() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            request("example.com", 443, 403, Some("allowlist")),
            request("example.com", 443, 403, Some("allowlist")),
        ],
    ));
    w.control.ingest_egress(&host).await.unwrap();

    let client = w.db.connect().await;
    let audit = client
        .query_one(
            "SELECT machine_id, team_id, outcome, detail FROM audit_events
              WHERE action = 'egress.denied'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(audit.get::<_, Option<Uuid>>(0), Some(id));
    assert_eq!(audit.get::<_, Option<Uuid>>(1), Some(w.team.id));
    assert_eq!(audit.get::<_, String>(2), "denied");
    assert_eq!(
        audit.get::<_, Value>(3),
        json!({"name": "example.com", "reason": "allowlist", "count": 2}),
        "repeats of one refusal in a read are one event"
    );
    let cut = client
        .query_one(
            "SELECT p.summary, o.detail FROM papercuts p
               JOIN papercut_occurrences o ON o.papercut_id = p.id
              WHERE p.kind = 'egress'",
            &[],
        )
        .await
        .unwrap();
    assert!(cut.get::<_, String>(0).contains("example.com"));
    assert!(cut.get::<_, String>(1).contains("/etc/hearth/egress.toml"));
}

#[tokio::test]
async fn only_a_refusal_of_policy_is_an_event_and_only_the_allowlist_a_papercut() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            request("github.com", 443, 200, None),
            request("github.com", 22, 403, Some("port")),
            request("metadata.example", 443, 403, Some("private_range")),
            request("busy.example", 443, 503, Some("busy")),
            request("gone.example", 443, 403, Some("unresolvable")),
        ],
    ));
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(rows(&w).await, 5, "every line is a row");
    assert_eq!(denied_events(&w).await, 2, "port and private_range");
    assert_eq!(papercuts(&w).await, 0, "neither is the operator's to allow");
}

#[tokio::test]
async fn a_lookup_the_allowlist_refused_is_an_event_and_a_papercut() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            json!({"at": AT, "kind": "dns", "slot": 7, "transport": "udp",
                 "name": "secret.evil.example", "status": 5, "ms": 0, "denied": "allowlist"})
            .to_string(),
        ],
    ));
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(rows(&w).await, 1, "the lookup is a row");
    assert_eq!(denied_events(&w).await, 1, "and an event");
    assert_eq!(papercuts(&w).await, 1, "and the operator can act on it");
}

#[tokio::test]
async fn a_guest_asking_for_endless_names_cannot_write_endless_events() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    let lines: Vec<String> = (0..100)
        // Letters: a papercut's fingerprint folds digits, so these are 100 names.
        .map(|i| {
            let (tens, ones) = (b'a' + i / 10, b'a' + i % 10);
            let name = format!("{}{}.example", tens as char, ones as char);
            request(&name, 443, 403, Some("allowlist"))
        })
        .collect();
    w.control
        .rpc()
        .reply_next(read(DAY1, "id-1", &name, 0, &lines));
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(rows(&w).await, 100, "the table keeps every line");
    assert_eq!(papercuts(&w).await, 32);
    assert_eq!(
        denied_events(&w).await,
        33,
        "32 groups and one saying more were dropped"
    );
    let more: Value =
        w.db.connect()
            .await
            .query_one(
                "SELECT detail FROM audit_events
              WHERE action = 'egress.denied' AND detail ? 'more_denials_in_this_read'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(more["more_denials_in_this_read"], 68);
}

#[tokio::test]
async fn a_line_that_is_not_a_row_is_skipped_and_the_log_goes_on() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            "not json".to_owned(),
            request("github.com", 443, 200, None),
            request("nul\u{0}byte.example", 443, 200, None),
        ],
    ));
    let done = w.control.ingest_egress(&host).await.unwrap();
    assert_eq!((done.rows, done.skipped), (2, 1), "{done:?}");
    assert_eq!(
        count(&w, "SELECT byte_offset FROM egress_log_cursors").await,
        300,
        "the cursor passed the bad line"
    );
}

#[tokio::test]
async fn the_end_of_a_day_moves_to_the_next_file_in_the_same_tick() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().clear();
    let mut first = read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("a.example", 443, 200, None)],
    );
    first["next_file"] = json!(DAY2);
    first["more"] = json!(true);
    w.control.rpc().reply_next(first);
    w.control.rpc().then_reply(read(
        DAY2,
        "id-2",
        &name,
        0,
        &[request("b.example", 443, 200, None)],
    ));
    let done = w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(done.rows, 2, "{done:?}");
    let calls = w.control.rpc().calls();
    assert_eq!(
        (calls[1]["file"].as_str(), calls[1]["from"].as_i64()),
        (Some(DAY2), Some(0))
    );
    let client = w.db.connect().await;
    let cursor = client
        .query_one(
            "SELECT file_name, file_identity, byte_offset FROM egress_log_cursors",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(cursor.get::<_, String>(0), DAY2);
    assert_eq!(cursor.get::<_, String>(1), "id-2");
    assert_eq!(cursor.get::<_, i64>(2), 100);
}

#[tokio::test]
async fn a_file_recreated_under_its_name_is_read_again_from_its_start() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("a.example", 443, 200, None)],
    ));
    w.control.ingest_egress(&host).await.unwrap();

    w.control.rpc().clear();
    // The host answers for the old offset, with another first line.
    w.control
        .rpc()
        .reply_next(read(DAY1, "id-new", &name, 100, &[]));
    w.control.rpc().then_reply(read(
        DAY1,
        "id-new",
        &name,
        0,
        &[request("b.example", 443, 200, None)],
    ));
    let done = w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(done.rows, 1, "{done:?}");
    let calls = w.control.rpc().calls();
    assert_eq!(calls[1]["from"], 0, "{calls:?}");
    assert_eq!(
        rows(&w).await,
        2,
        "offset 0 of each identity is its own row"
    );
}

#[tokio::test]
async fn a_host_without_egress_or_without_the_op_is_left_alone() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    w.control.rpc().reply_next(json!({"enabled": false}));
    assert_eq!(w.control.ingest_egress(&host).await.unwrap().rows, 0);
    w.control
        .rpc()
        .fail_next("unknown variant `egress_log`, expected one of `create`, `start`");
    assert_eq!(w.control.ingest_egress(&host).await.unwrap().rows, 0);
    assert_eq!(
        count(&w, "SELECT count(*) FROM egress_log_cursors").await,
        0
    );
    w.control.rpc().fail_next("the host's disk is on fire");
    assert!(
        w.control.ingest_egress(&host).await.is_err(),
        "a real failure is reported"
    );
}

#[tokio::test]
async fn the_usage_sample_brings_the_log_in_and_a_log_failure_does_not_fail_the_sample() {
    let w = World::new().await;
    machine(&w).await;
    let client = w.db.connect().await;
    let reset = "UPDATE hosts SET usage_sampled_at = NULL";
    client.execute(reset, &[]).await.unwrap();
    let sampled = w.control.sample_usage().await.unwrap();
    assert_eq!(
        (sampled.hosts, sampled.egress_failed.len()),
        (1, 0),
        "{sampled:?}"
    );
    assert!(
        w.control.rpc().ops().contains(&"egress_log".to_owned()),
        "{:?}",
        w.control.rpc().ops()
    );

    // The usage reply, then a failing log read.
    client.execute(reset, &[]).await.unwrap();
    w.control
        .rpc()
        .fail_on_op("egress_log", "cannot read the log");
    let sampled = w.control.sample_usage().await.unwrap();
    assert_eq!(sampled.hosts, 1, "{sampled:?}");
    assert_eq!(sampled.egress_failed.len(), 1, "{sampled:?}");
}

#[tokio::test]
async fn the_list_shows_refusals_by_default_newest_first_and_dns_only_when_asked() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    let at = |second: u32, host: &str, denied: Option<&str>| {
        let mut row = json!({"at": format!("2099-11-03T12:00:{second:02}.000Z"), "slot": 7,
                             "method": "CONNECT", "host": host, "port": 443,
                             "status": if denied.is_some() { 403 } else { 200 }});
        if let Some(reason) = denied {
            row["denied"] = json!(reason);
        }
        row.to_string()
    };
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[
            at(1, "old.example", Some("allowlist")),
            at(2, "ok.example", None),
            at(3, "new.example", Some("allowlist")),
            json!({"at": "2099-11-03T12:00:04.000Z", "kind": "dns", "slot": 7, "transport": "udp",
                   "name": "dns.example", "status": 0, "ms": 1})
            .to_string(),
        ],
    ));
    w.control.ingest_egress(&host).await.unwrap();
    let client = w.db.connect().await;
    let denied = recent_outbound(&client, id, true, 100).await.unwrap();
    let names: Vec<&str> = denied.iter().map(|r| r.host.as_str()).collect();
    assert_eq!(names, vec!["new.example", "old.example"]);
    let all = recent_outbound(&client, id, false, 2).await.unwrap();
    let names: Vec<&str> = all.iter().map(|r| r.host.as_str()).collect();
    assert_eq!(
        names,
        vec!["dns.example", "new.example"],
        "the limit applies"
    );
    assert_eq!(all[0].kind, "dns");
    assert!(
        recent_outbound(&client, Uuid::new_v4(), false, 100)
            .await
            .unwrap()
            .is_empty(),
        "another machine's list is its own"
    );
}

/// One row `age` days old, of `kind`, at `offset`.
async fn aged(w: &World, host: Uuid, kind: &str, age: i32, offset: i64) {
    w.db.connect()
        .await
        .execute(
            "INSERT INTO egress_requests (host_id, slot, at, kind, method, host, port, status,
                 bytes_up, bytes_down, ms, file_identity, byte_offset)
             VALUES ($1, 7, clock_timestamp() - make_interval(days => $3), $2, 'GET', 'a.example',
                 80, 200, 0, 0, 0, 'id', $4)",
            &[&host, &kind, &age, &offset],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn old_rows_expire_lookups_sooner_than_requests() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    aged(&w, host.id, "request", 40, 0).await;
    aged(&w, host.id, "request", 10, 1).await;
    aged(&w, host.id, "dns", 10, 2).await;
    aged(&w, host.id, "dns", 3, 3).await;
    assert_eq!(w.control.prune_egress().await.unwrap(), 2);
    let client = w.db.connect().await;
    let kept: Vec<i64> = client
        .query(
            "SELECT byte_offset FROM egress_requests ORDER BY byte_offset",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(kept, vec![1, 3], "a young request and a young lookup stay");
    assert_eq!(
        w.control.prune_egress().await.unwrap(),
        0,
        "nothing else is due"
    );
}

#[tokio::test]
async fn pruning_removes_a_bounded_batch_each_tick() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    w.db.connect()
        .await
        .execute(
            "INSERT INTO egress_requests (host_id, slot, at, kind, method, host, port, status,
                 bytes_up, bytes_down, ms, file_identity, byte_offset)
             SELECT $1, 7, clock_timestamp() - interval '40 days', 'dns', 'udp', 'a.example',
                 53, 0, 0, 0, 0, 'id', i FROM generate_series(1, 6000) i",
            &[&host.id],
        )
        .await
        .unwrap();
    assert_eq!(w.control.prune_egress().await.unwrap(), 5000);
    assert_eq!(rows(&w).await, 1000);
    assert_eq!(w.control.prune_egress().await.unwrap(), 1000);
}

#[tokio::test]
async fn the_usage_sample_runs_retention() {
    let w = World::new().await;
    let (_, _, host) = machine(&w).await;
    aged(&w, host.id, "dns", 40, 0).await;
    let sampled = w.control.sample_usage().await.unwrap();
    assert!(sampled.egress_failed.is_empty(), "{sampled:?}");
    assert_eq!(rows(&w).await, 0);
}

#[tokio::test]
async fn a_row_can_expire_but_cannot_be_rewritten() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("a.example", 443, 200, None)],
    ));
    w.control.ingest_egress(&host).await.unwrap();
    let client = w.db.connect().await;
    assert!(
        client
            .batch_execute("UPDATE egress_requests SET host = 'changed'")
            .await
            .is_err()
    );
    assert_eq!(rows(&w).await, 1);
}

#[tokio::test]
async fn a_line_older_than_the_machine_now_on_its_slot_is_not_that_machines() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    // Slot 7 was someone else's when this line was written.
    let old = json!({"at": "2020-01-01T00:00:00.000Z", "slot": 7, "method": "CONNECT",
                     "host": "secret.example", "port": 443, "status": 403, "denied": "allowlist"})
    .to_string();
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[old, request("mine.example", 443, 403, Some("allowlist"))],
    ));
    w.control.ingest_egress(&host).await.unwrap();

    let client = w.db.connect().await;
    let listed = recent_outbound(&client, id, false, 100).await.unwrap();
    let names: Vec<&str> = listed.iter().map(|r| r.host.as_str()).collect();
    assert_eq!(
        names,
        vec!["mine.example"],
        "the old line is not on this machine's list"
    );
    let orphan = client
        .query_one(
            "SELECT machine_id, team_id, person_id FROM egress_requests WHERE host = 'secret.example'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(orphan.get::<_, Option<Uuid>>(0), None);
    assert_eq!(orphan.get::<_, Option<Uuid>>(1), None);
    assert_eq!(orphan.get::<_, Option<Uuid>>(2), None);
    assert_eq!(
        papercuts(&w).await,
        1,
        "no papercut lands on this team for the old line"
    );
    let events = client
        .query_one(
            "SELECT count(*) FROM audit_events
              WHERE action = 'egress.denied' AND team_id IS NULL AND detail->>'name' = 'secret.example'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(events.get::<_, i64>(0), 1, "the audit row names no team");
}

#[tokio::test]
async fn a_name_is_stored_as_the_allowlist_compares_it() {
    let w = World::new().await;
    let (id, name, host) = machine(&w).await;
    w.control.rpc().reply_next(read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("Example.COM.", 443, 403, Some("allowlist"))],
    ));
    w.control.ingest_egress(&host).await.unwrap();
    let client = w.db.connect().await;
    let listed = recent_outbound(&client, id, true, 10).await.unwrap();
    assert_eq!(listed[0].host, "example.com");
    w.control
        .ask_to_allow(&w.alice, "acme", "dev", &listed[0].host)
        .await
        .expect("what the list shows can be asked for");
}

#[tokio::test]
async fn the_log_comes_in_when_the_approved_names_cannot_be_sent() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    let mut read_one = read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("a.example", 443, 200, None)],
    );
    read_one["allow_digest"] = json!("differs");
    w.control.rpc().reply_next(read_one);
    w.control
        .rpc()
        .fail_on_op("egress_allow", "cannot write the list");
    let done = w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(rows(&w).await, 1, "traffic is recorded regardless");
    assert_eq!(done.rows, 1);
    assert!(
        done.approved_error
            .unwrap()
            .contains("cannot write the list")
    );
}

#[tokio::test]
async fn the_approved_names_are_sent_once_per_tick_however_many_reads_it_takes() {
    let w = World::new().await;
    let (_, name, host) = machine(&w).await;
    w.control.rpc().clear();
    let mut first = read(
        DAY1,
        "id-1",
        &name,
        0,
        &[request("a.example", 443, 200, None)],
    );
    first["allow_digest"] = json!("differs");
    first["next_file"] = json!(DAY2);
    first["more"] = json!(true);
    let mut second = read(
        DAY2,
        "id-2",
        &name,
        0,
        &[request("b.example", 443, 200, None)],
    );
    second["allow_digest"] = json!("differs");
    w.control.rpc().reply_next(first);
    w.control.rpc().then_reply(second);
    w.control
        .rpc()
        .then_reply(json!({"enabled": true, "digest": names_digest(&[]), "count": 0}));
    w.control.ingest_egress(&host).await.unwrap();
    assert_eq!(rows(&w).await, 2);
    let pushes = w
        .control
        .rpc()
        .ops()
        .iter()
        .filter(|op| *op == "egress_allow")
        .count();
    assert_eq!(pushes, 1, "{:?}", w.control.rpc().ops());
}
