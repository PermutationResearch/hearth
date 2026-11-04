//! The Rust client must send what GitHub's Go client sends. The fixture is the Go
//! client's own requests, recorded by `conformance/record.sh` against a stand-in
//! that answers from the same script. See `PROVENANCE.md`.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{FAR_FUTURE, Fake, Reply, Seen, admin_jwt, client_for, fast_retry};
use hearth_actions::{JobEvent, MessageId, NewScaleSet, RequestId, RunnerId};
use serde::Deserialize;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/go-wire.jsonl");

#[derive(Debug, Clone, Deserialize)]
struct Exchange {
    method: String,
    path: String,
    query: String,
    accept: String,
    content_type: String,
    authorization: String,
    capacity: String,
    body: String,
    status: u16,
    response: String,
}

fn sorted_query(query: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.sort();
    pairs
}

fn json_or_text(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_string()))
}

/// One request, in a form that can be compared and read in a failure.
fn render(
    method: &str,
    path: &str,
    query: &str,
    accept: &str,
    content_type: &str,
    authorization: &str,
    capacity: &str,
    body: &str,
) -> String {
    format!(
        "{method} {path} query={:?} accept={accept:?} content-type={content_type:?} \
         authorization={authorization:?} capacity={capacity:?} body={}",
        sorted_query(query),
        json_or_text(body),
    )
}

fn render_expected(e: &Exchange) -> String {
    render(
        &e.method,
        &e.path,
        &e.query,
        &e.accept,
        &e.content_type,
        &e.authorization,
        &e.capacity,
        &e.body,
    )
}

fn render_seen(seen: &Seen, base: &str, admin: &str) -> String {
    let authorization = if seen.path.ends_with("/access_tokens") {
        "Bearer {APP_JWT}".to_string()
    } else {
        seen.header("authorization").replace(admin, "{ADMIN_JWT}")
    };
    // reqwest adds `accept: */*` where Go sends none. Neither is a choice.
    let accept = match seen.header("accept") {
        "*/*" => "",
        other => other,
    };
    let body = String::from_utf8_lossy(&seen.body).replace(base, "{BASE}");
    render(
        &seen.method,
        &seen.path,
        &seen.query,
        accept,
        seen.header("content-type"),
        &authorization,
        seen.header("x-scalesetmaxcapacity"),
        body.trim(),
    )
}

#[tokio::test]
async fn the_rust_client_sends_what_the_go_client_sends() {
    let script: Vec<Exchange> = FIXTURE
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(!script.is_empty(), "the fixture is empty");
    let admin = admin_jwt(FAR_FUTURE);

    let next = Arc::new(AtomicUsize::new(0));
    let base_slot: Arc<Mutex<String>> = Arc::default();
    let fake = {
        let (script, next, base_slot, admin) = (
            script.clone(),
            next.clone(),
            base_slot.clone(),
            admin.clone(),
        );
        Fake::start(move |_seen: &Seen| {
            let entry = &script[next.fetch_add(1, Ordering::SeqCst).min(script.len() - 1)];
            let base = base_slot.lock().unwrap().clone();
            Reply {
                status: entry.status,
                headers: Vec::new(),
                body: entry
                    .response
                    .replace("{BASE}", &base)
                    .replace("{ADMIN_JWT}", &admin),
                delay: std::time::Duration::ZERO,
            }
        })
        .await
    };
    *base_slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());

    let group = client.runner_group("default").await.unwrap();
    assert!(
        client
            .scale_set(group.id, "hearth")
            .await
            .unwrap()
            .is_none()
    );
    let set = client
        .create_scale_set(&NewScaleSet {
            name: "hearth".into(),
            runner_group: group.id,
            labels: vec!["hearth".into()],
        })
        .await
        .unwrap();
    let session = client.open_session(set.id, "hearth-test").await.unwrap();
    assert_eq!(session.statistics().unwrap().total_assigned_jobs, 2);

    assert!(session.get_message(None, 2).await.unwrap().is_none());
    let first = session.get_message(None, 2).await.unwrap().unwrap();
    assert_eq!(first.id, MessageId(5));
    let JobEvent::Available(job) = &first.events[0] else {
        panic!("expected JobAvailable: {first:?}");
    };
    assert_eq!(job.request_id, RequestId(9101));
    assert_eq!(job.event_name, "push");
    let acquired = session.acquire_jobs(&[job.request_id]).await.unwrap();
    assert_eq!(acquired, [RequestId(9101)]);
    session.delete_message(first.id).await.unwrap();

    let jit = client
        .generate_jit_config(set.id, "r1", "_work")
        .await
        .unwrap();
    assert_eq!(jit.encoded.expose(), "fake-jit-config");

    let second = session
        .get_message(Some(first.id), 2)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(second.events[0], JobEvent::Assigned(_)));
    assert!(matches!(
        &second.events[1],
        JobEvent::Started { runner_id: RunnerId(11), runner_name, .. } if runner_name == "r1"
    ));
    assert!(matches!(
        &second.events[2],
        JobEvent::Completed { result, .. } if result == "succeeded"
    ));
    session.delete_message(second.id).await.unwrap();

    let runner = client.runner_by_name("r1").await.unwrap().unwrap();
    client.remove_runner(runner.id).await.unwrap();
    session.close().await.unwrap();
    client.delete_scale_set(set.id).await.unwrap();

    let expected: Vec<String> = script.iter().map(render_expected).collect();
    let actual: Vec<String> = fake
        .seen()
        .iter()
        .map(|seen| render_seen(seen, &fake.base, &admin))
        .collect();
    assert_eq!(
        expected.join("\n"),
        actual.join("\n"),
        "the first line is the Go client's requests, the second this client's"
    );
    fake.stop().await;
}
