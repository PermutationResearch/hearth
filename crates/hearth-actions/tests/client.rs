//! Behaviour through the public API, against a local stand-in.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::{FAR_FUTURE, Fake, Reply, client_for, fast_retry, reply, sign_in, test_key};
use hearth_actions::{
    ApiKind, Client, ClientConfig, Error, MessageId, RateLimitClass, RequestId, RetryOptions,
    ScaleSetId, Secret, Target,
};

const SESSION: &str = r#"{"sessionId":"s1","messageQueueUrl":"QUEUE/queue/7?sessionId=s1","messageQueueAccessToken":"TOKEN"}"#;
const EMPTY_LIST: &str = r#"{"count":0,"value":[]}"#;
const EMPTY_MESSAGE: &str =
    r#"{"messageId":5,"messageType":"RunnerScaleSetJobMessages","body":"[]"}"#;

fn session_body(base: &str, token: &str) -> String {
    SESSION.replace("QUEUE", base).replace("TOKEN", token)
}

/// Sign-in, then session requests answered with the token numbered by `refreshes`.
fn session_script(
    base: Arc<std::sync::Mutex<String>>,
    refreshes: Arc<AtomicUsize>,
    queue: impl Fn(&common::Seen) -> Reply + Send + Sync + 'static,
) -> impl Fn(&common::Seen) -> Reply + Send + Sync + 'static {
    move |seen| {
        let base = base.lock().unwrap().clone();
        if let Some(answer) = sign_in(seen, &base, FAR_FUTURE) {
            return answer;
        }
        if seen.is("POST", "/sessions") {
            return reply(200, session_body(&base, "queue-1"));
        }
        if seen.method == "PATCH" {
            let n = refreshes.fetch_add(1, Ordering::SeqCst) + 2;
            return reply(200, session_body(&base, &format!("queue-{n}")));
        }
        queue(seen)
    }
}

async fn start_session(
    queue: impl Fn(&common::Seen) -> Reply + Send + Sync + 'static,
) -> (Fake, Client) {
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let fake = Fake::start(session_script(slot.clone(), refreshes, queue)).await;
    *slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());
    (fake, client)
}

#[tokio::test]
async fn an_expired_queue_token_is_refreshed_and_the_poll_repeated() {
    let (fake, client) = start_session(|seen| {
        if seen.header("authorization") == "Bearer queue-1" {
            reply(401, "")
        } else {
            reply(200, EMPTY_MESSAGE)
        }
    })
    .await;
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();

    let message = session.get_message(None, 1).await.unwrap().unwrap();

    assert_eq!(message.id, MessageId(5));
    assert_eq!(
        fake.seen().iter().filter(|s| s.method == "PATCH").count(),
        1
    );
    fake.stop().await;
}

#[tokio::test]
async fn still_expired_after_one_refresh_is_an_error() {
    let (fake, client) = start_session(|_| reply(401, "")).await;
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();

    let error = session.get_message(None, 1).await.unwrap_err();

    assert_eq!(error.api_kind(), Some(ApiKind::QueueTokenExpired));
    assert_eq!(
        fake.seen().iter().filter(|s| s.method == "PATCH").count(),
        1
    );
    fake.stop().await;
}

#[tokio::test]
async fn concurrent_callers_share_one_refresh() {
    let (fake, client) = start_session(|seen| {
        if seen.header("authorization") == "Bearer queue-1" {
            reply(401, "")
        } else if seen.method == "DELETE" {
            reply(204, "")
        } else {
            reply(200, EMPTY_MESSAGE)
        }
    })
    .await;
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();

    let (poll, ack) = tokio::join!(
        session.get_message(None, 1),
        session.delete_message(MessageId(5))
    );

    poll.unwrap();
    ack.unwrap();
    assert_eq!(
        fake.seen().iter().filter(|s| s.method == "PATCH").count(),
        1
    );
    fake.stop().await;
}

#[tokio::test]
async fn a_session_held_elsewhere_is_a_conflict() {
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let inner = slot.clone();
    let fake = Fake::start(move |seen| {
        let base = inner.lock().unwrap().clone();
        sign_in(seen, &base, FAR_FUTURE).unwrap_or_else(|| {
            reply(
                409,
                r#"{"typeName":"TaskAgentSessionConflictException","message":"held"}"#,
            )
        })
    })
    .await;
    *slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());

    let error = client
        .open_session(ScaleSetId(7), "owner")
        .await
        .unwrap_err();

    assert_eq!(error.api_kind(), Some(ApiKind::Conflict));
    fake.stop().await;
}

#[tokio::test]
async fn acquiring_uses_the_queue_token_and_reports_what_github_granted() {
    let (fake, client) = start_session(|seen| {
        assert_eq!(seen.header("authorization"), "Bearer queue-1");
        reply(200, r#"{"count":1,"value":[2]}"#)
    })
    .await;
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();

    let acquired = session
        .acquire_jobs(&[RequestId(1), RequestId(2)])
        .await
        .unwrap();

    assert_eq!(acquired, [RequestId(2)]);
    fake.stop().await;
}

#[tokio::test]
async fn a_stalled_poll_is_retried_in_a_new_window() {
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = polls.clone();
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let inner = slot.clone();
    let fake = Fake::start(move |seen| {
        let base = inner.lock().unwrap().clone();
        if let Some(answer) = sign_in(seen, &base, FAR_FUTURE) {
            return answer;
        }
        if seen.is("POST", "/sessions") {
            return reply(200, session_body(&base, "queue-1"));
        }
        let mut answer = reply(202, "");
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            answer.delay = Duration::from_secs(5);
        }
        answer
    })
    .await;
    *slot.lock().unwrap() = fake.base.clone();
    let retry = RetryOptions {
        poll_timeout: Duration::from_millis(200),
        ..fast_retry()
    };
    let client = client_for(&fake.base, retry);
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();

    assert!(session.get_message(None, 1).await.unwrap().is_none());

    assert_eq!(polls.load(Ordering::SeqCst), 2);
    fake.stop().await;
}

/// A client whose every request past sign-in gets `answer`, with the number of
/// requests made to the runner group endpoint.
async fn after_sign_in(answer: impl Fn() -> Reply + Send + Sync + 'static) -> (Fake, Client) {
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let inner = slot.clone();
    let fake = Fake::start(move |seen| {
        let base = inner.lock().unwrap().clone();
        sign_in(seen, &base, FAR_FUTURE).unwrap_or_else(&answer)
    })
    .await;
    *slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());
    (fake, client)
}

const GROUPS: &str = "/runnergroups/";
const ONE_GROUP: &str = r#"{"count":1,"value":[{"id":1,"name":"default"}]}"#;

#[tokio::test]
async fn server_errors_are_retried_until_one_succeeds() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let (fake, client) = after_sign_in(move || {
        if counted.fetch_add(1, Ordering::SeqCst) < 2 {
            reply(502, "bad gateway")
        } else {
            reply(200, ONE_GROUP)
        }
    })
    .await;

    client.runner_group("default").await.unwrap();

    assert_eq!(fake.count("GET", GROUPS), 3);
    fake.stop().await;
}

#[tokio::test]
async fn retries_stop_at_the_limit_and_report_the_last_answer() {
    let (fake, client) = after_sign_in(|| reply(503, "unavailable")).await;

    let error = client.runner_group("default").await.unwrap_err();

    let Error::Api(api) = error else {
        panic!("expected an API error: {error:?}");
    };
    assert_eq!((api.status, api.message.as_str()), (503, "unavailable"));
    assert_eq!(fake.count("GET", GROUPS), 5);
    fake.stop().await;
}

#[tokio::test]
async fn not_implemented_and_client_errors_are_not_retried() {
    for status in [501, 400, 401, 404] {
        let (fake, client) = after_sign_in(move || reply(status, "no")).await;
        client.runner_group("default").await.unwrap_err();
        assert_eq!(fake.count("GET", GROUPS), 1, "status {status}");
        fake.stop().await;
    }
}

#[tokio::test]
async fn too_many_requests_waits_for_retry_after() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let (fake, client) = after_sign_in(move || {
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut answer = reply(429, "slow down");
            answer.headers.push(("retry-after", "1".into()));
            answer
        } else {
            reply(200, ONE_GROUP)
        }
    })
    .await;
    let started = Instant::now();

    client.runner_group("default").await.unwrap();

    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "retried after {:?}",
        started.elapsed()
    );
    fake.stop().await;
}

#[tokio::test]
async fn a_rate_limited_403_is_classified_and_not_retried() {
    let (fake, client) = after_sign_in(|| {
        let mut answer = reply(403, "API rate limit exceeded");
        answer.headers.push(("x-ratelimit-remaining", "0".into()));
        answer
    })
    .await;

    let error = client.runner_group("default").await.unwrap_err();

    assert!(matches!(
        error.api_kind(),
        Some(ApiKind::RateLimited {
            class: RateLimitClass::Primary,
            ..
        })
    ));
    assert_eq!(fake.count("GET", GROUPS), 1);
    fake.stop().await;
}

#[tokio::test]
async fn a_secondary_limit_message_is_recognised() {
    let (fake, client) = after_sign_in(|| {
        reply(
            403,
            r#"{"message":"You have exceeded a secondary rate limit"}"#,
        )
    })
    .await;

    let error = client.runner_group("default").await.unwrap_err();

    assert!(matches!(
        error.api_kind(),
        Some(ApiKind::RateLimited {
            class: RateLimitClass::Secondary,
            ..
        })
    ));
    fake.stop().await;
}

#[tokio::test]
async fn a_busy_runner_is_reported_as_still_running() {
    let (fake, client) = after_sign_in(|| {
        reply(
            400,
            r#"{"typeName":"GitHub.Actions.JobStillRunningException, Sdk","message":"busy"}"#,
        )
    })
    .await;

    let error = client
        .remove_runner(hearth_actions::RunnerId(11))
        .await
        .unwrap_err();

    assert_eq!(error.api_kind(), Some(ApiKind::JobStillRunning));
    fake.stop().await;
}

#[tokio::test]
async fn the_registration_exchange_alone_retries_401_and_403() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let inner = slot.clone();
    let fake = Fake::start(move |seen| {
        let base = inner.lock().unwrap().clone();
        if seen.path.ends_with("/actions/runner-registration") {
            match counted.fetch_add(1, Ordering::SeqCst) {
                0 => return reply(401, ""),
                1 => return reply(403, ""),
                _ => {}
            }
        }
        sign_in(seen, &base, FAR_FUTURE).unwrap_or_else(|| reply(200, ONE_GROUP))
    })
    .await;
    *slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());

    client.runner_group("default").await.unwrap();

    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    fake.stop().await;
}

#[tokio::test]
async fn the_admin_token_is_reused_until_near_expiry() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (exp, sign_ins) in [(now + 3600, 1), (now + 30, 2)] {
        let slot: Arc<std::sync::Mutex<String>> = Arc::default();
        let inner = slot.clone();
        let fake = Fake::start(move |seen| {
            let base = inner.lock().unwrap().clone();
            sign_in(seen, &base, exp).unwrap_or_else(|| reply(200, ONE_GROUP))
        })
        .await;
        *slot.lock().unwrap() = fake.base.clone();
        let client = client_for(&fake.base, fast_retry());

        client.runner_group("default").await.unwrap();
        client.runner_group("default").await.unwrap();

        assert_eq!(
            fake.count("POST", "/access_tokens"),
            sign_ins,
            "token expiring in {} s",
            exp - now
        );
        fake.stop().await;
    }
}

#[tokio::test]
async fn concurrent_requests_sign_in_once() {
    let (fake, client) = after_sign_in(|| reply(200, ONE_GROUP)).await;

    let (a, b, c) = tokio::join!(
        client.runner_group("default"),
        client.runner_group("default"),
        client.runner_group("default"),
    );

    a.unwrap();
    b.unwrap();
    c.unwrap();
    assert_eq!(fake.count("POST", "/access_tokens"), 1);
    fake.stop().await;
}

#[tokio::test]
async fn the_app_jwt_is_rs256_signed_with_the_apps_key_and_short_lived() {
    #[derive(serde::Deserialize)]
    struct Claims {
        iss: String,
        iat: u64,
        exp: u64,
    }
    let (fake, client) = after_sign_in(|| reply(200, ONE_GROUP)).await;

    client.runner_group("default").await.unwrap();

    let seen = fake.seen();
    let request = seen
        .iter()
        .find(|s| s.path.ends_with("/access_tokens"))
        .unwrap();
    let token = request
        .header("authorization")
        .strip_prefix("Bearer ")
        .unwrap();
    let key = jsonwebtoken::DecodingKey::from_rsa_pem(test_key().1.as_bytes()).unwrap();
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
    validation.set_issuer(&["Iv1.test"]);
    let claims = jsonwebtoken::decode::<Claims>(token, &key, &validation)
        .unwrap()
        .claims;
    assert_eq!(claims.iss, "Iv1.test");
    assert!(
        claims.exp - claims.iat <= 600,
        "GitHub allows ten minutes at most"
    );
    fake.stop().await;
}

#[tokio::test]
async fn secrets_stay_out_of_debug_output_and_errors() {
    let slot: Arc<std::sync::Mutex<String>> = Arc::default();
    let inner = slot.clone();
    let fake = Fake::start(move |seen| {
        let base = inner.lock().unwrap().clone();
        if let Some(answer) = sign_in(seen, &base, FAR_FUTURE) {
            return answer;
        }
        if seen.is("POST", "/sessions") {
            return reply(200, session_body(&base, "queue-secret"));
        }
        if seen.path.ends_with("/generatejitconfig") {
            return reply(
                200,
                r#"{"runner":{"id":1,"name":"r"},"encodedJITConfig":"jit-secret"}"#,
            );
        }
        reply(418, "no")
    })
    .await;
    *slot.lock().unwrap() = fake.base.clone();
    let client = client_for(&fake.base, fast_retry());
    let session = client.open_session(ScaleSetId(7), "owner").await.unwrap();
    let jit = client
        .generate_jit_config(ScaleSetId(7), "r", "_work")
        .await
        .unwrap();
    let error = session.get_message(None, 1).await.unwrap_err();

    let shown = format!("{client:?} {session:?} {jit:?} {error:?} {error}");

    for secret in [
        "jit-secret",
        "queue-secret",
        "fake-registration-token",
        "fake-installation-token",
        "sessionId=s1",
        "PRIVATE KEY",
    ] {
        assert!(!shown.contains(secret), "{secret} leaked into: {shown}");
    }
    assert_eq!(jit.encoded.expose(), "jit-secret");
    fake.stop().await;
}

#[test]
fn a_bad_key_or_missing_settings_are_refused_without_echoing_the_key() {
    let config = |key: &str, client_id: &str, installation_id| ClientConfig {
        target: Target::parse("https://github.com/acme/app").unwrap(),
        client_id: client_id.into(),
        installation_id,
        private_key_pem: Secret::new(key),
        system: "t".into(),
        subsystem: "t".into(),
        api_base: None,
        retry: RetryOptions::default(),
    };
    let bad = Client::new(config("not-a-key-value", "id", 1))
        .unwrap_err()
        .to_string();
    assert!(!bad.contains("not-a-key-value"), "{bad}");
    let good = &test_key().0;
    assert!(Client::new(config(good, " ", 1)).is_err());
    assert!(Client::new(config(good, "id", 0)).is_err());
    assert!(Client::new(config(good, "id", 1)).is_ok());
}

#[test]
fn a_host_other_than_github_must_name_its_api() {
    let error = Client::new(ClientConfig {
        target: Target::parse("https://ghe.example/acme/app").unwrap(),
        client_id: "id".into(),
        installation_id: 1,
        private_key_pem: Secret::new(test_key().0.clone()),
        system: "t".into(),
        subsystem: "t".into(),
        api_base: None,
        retry: RetryOptions::default(),
    })
    .unwrap_err();
    assert!(error.to_string().contains("api_base"), "{error}");
}

#[tokio::test]
async fn listing_no_scale_set_is_none_and_two_is_an_error() {
    let (fake, client) = after_sign_in(|| reply(200, EMPTY_LIST)).await;
    let group = hearth_actions::RunnerGroupId(1);
    assert!(client.scale_set(group, "hearth").await.unwrap().is_none());
    fake.stop().await;

    let (fake, client) = after_sign_in(|| {
        reply(
            200,
            r#"{"count":2,"value":[{"id":1,"name":"a"},{"id":2,"name":"a"}]}"#,
        )
    })
    .await;
    assert!(client.scale_set(group, "a").await.is_err());
    fake.stop().await;
}
