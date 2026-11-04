#![cfg(feature = "synthetic-provider")]
mod common;
#[path = "gateway_proxy/recovery.rs"]
mod recovery;
#[path = "gateway_proxy/support.rs"]
mod support;
use support::*;

#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires the Linux protected-key fixture"
)]
#[tokio::test]
async fn identity_requests_obey_the_decoded_body_limit() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let mut boundary = request();
    boundary.extend_from_slice(b"        ");
    let mut limit = limits();
    limit.decoded_body_bytes = boundary.len();
    let (proxy, token) = f.proxy(&upstream, ModelApi::OpenaiResponses, limit).await;
    for headers in [&[][..], &[("content-encoding", "identity")][..]] {
        let response = send(
            &proxy,
            &token,
            "POST",
            "/v1/responses",
            boundary.clone(),
            headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response.into_body().collect().await.unwrap();
        let mut oversized = boundary.clone();
        oversized.push(b' ');
        let response = send(&proxy, &token, "POST", "/v1/responses", oversized, headers).await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let _ = response.into_body().collect().await.unwrap();
    }
    finish(&proxy, &mut upstream).await;
    let seen = upstream.seen().await;
    assert_eq!(seen.len(), 2, "only bodies at the limit reach the upstream");
    assert!(seen.iter().all(|request| request.body == boundary));
    f.db.drop_db().await;
}

#[tokio::test]
async fn missing_authoritative_context_capacity_refuses_before_reservation_or_upstream() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let mut config = f.config(&upstream, ModelApi::OpenaiResponses);
    config.context_window_tokens = None;
    let (proxy, token) = f.proxy_config(config, limits()).await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let _ = response.into_body().collect().await;
    finish(&proxy, &mut upstream).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "no local token estimate can authorize an unfunded native call"
    );
    assert!(upstream.seen().await.is_empty());
    assert_eq!(f.counts().await, (0, 0));
    f.db.drop_db().await;
}

#[tokio::test]
async fn missing_output_cap_preserves_raw_codex_bytes_and_reserves_full_authoritative_envelope() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let raw =
        br#"{ "model":"native-fixture", "input":"a Codex-style uncapped request", "stream":true }"#
            .to_vec();
    let response = send(&proxy, &token, "POST", "/v1/responses", raw.clone(), &[]).await;
    let status = response.status();
    let _ = response.into_body().collect().await;
    finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    let seen = upstream.seen().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].body, raw,
        "Hearth must not inject a cap into signed/native request bytes"
    );
    let reserved: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT reserved_micros FROM gateway_reservations WHERE thread_id=$1",
                &[&f.thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        reserved, 20000,
        "10,000 total token capacity times the maximum configured rate of two microdollars"
    );
    assert_eq!(f.counts().await, (1, 1));
    f.db.drop_db().await;
}

#[tokio::test]
async fn utf8_request_cannot_use_an_approximate_token_count_as_a_funding_upper_bound() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let accounting = GatewayAccounting::new(f.db.pool.clone(), "control-tests").unwrap();
    accounting
        .set_limit(
            &Principal::User {
                id: f.person,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            f.team,
            Some(f.person),
            15000,
        )
        .await
        .unwrap();
    let raw=serde_json::to_vec(&json!({"model":"native-fixture","input":"🌍漢字".repeat(128),"stream":true,"max_output_tokens":32})).unwrap();
    let response = send(&proxy, &token, "POST", "/v1/responses", raw, &[]).await;
    let status = response.status();
    let _ = response.into_body().collect().await;
    finish(&proxy, &mut upstream).await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "15,000 cannot fund the authoritative 20,000 envelope, even when a byte-ratio estimate is small"
    );
    assert!(upstream.seen().await.is_empty());
    assert_eq!(f.counts().await, (0, 0));
    f.db.drop_db().await;
}

#[tokio::test]
async fn responses_preserve_native_bytes_auth_and_sse_while_settling_one_real_usage_row() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let reply = completed();
    let expected = wire(&reply);
    let mut upstream = Upstream::start(reply).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let raw = request();
    let response = send(
        &proxy,
        &token,
        "POST",
        "/v1/responses",
        raw.clone(),
        &[
            ("x-api-key", "guest-secret"),
            ("x-hearth-machine", "forged"),
        ],
    )
    .await;
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&bytes[..], expected);
    let seen = upstream.seen().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body, raw);
    assert_eq!(seen[0].uri, "/v1/responses");
    assert_eq!(
        seen[0].headers["authorization"],
        "Bearer upstream-test-secret"
    );
    assert!(seen[0].headers.get("x-api-key").is_none());
    assert!(
        !seen[0]
            .headers
            .values()
            .any(|v| v.as_bytes() == token.as_bytes())
    );
    assert_eq!(f.counts().await, (1, 1));
    assert_eq!(report.completed, 1);
    assert_eq!(report.accounting_failures, 0);
    let row =
        f.db.connect()
            .await
            .query_one(
                "SELECT input_tokens,output_tokens,cost_micros FROM model_calls WHERE thread_id=$1",
                &[&f.thread],
            )
            .await
            .unwrap();
    assert_eq!(
        (
            row.get::<_, Option<i64>>(0),
            row.get::<_, Option<i64>>(1),
            row.get::<_, Option<i64>>(2)
        ),
        (Some(12), Some(3), Some(18))
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn anthropic_preserves_beta_headers_thinking_cache_and_cumulative_usage() {
    let f = fixture(ModelApi::AnthropicMessages).await;
    let bytes=b": ping\r\n\r\nevent: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":0,\"cache_read_input_tokens\":3,\"cache_creation_input_tokens\":2}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_vec();
    let mut upstream = Upstream::start(UpstreamReply::Stream {
        chunks: vec![bytes[..7].to_vec(), bytes[7..].to_vec()],
        stall: false,
    })
    .await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::AnthropicMessages, limits())
        .await;
    let count_body = br#"{"model":"claude-fixture","messages":[]}"#.to_vec();
    *upstream.state.reply.lock().await = UpstreamReply::Fixed {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        body: br#"{"input_tokens":10}"#.to_vec(),
    };
    let count = send(
        &proxy,
        &token,
        "POST",
        "/v1/messages/count_tokens?beta=true",
        count_body.clone(),
        &[("anthropic-version", "2023-06-01")],
    )
    .await;
    let count_status = count.status();
    let count_reply = count.into_body().collect().await.unwrap().to_bytes();
    let count_ledger = f.counts().await;
    *upstream.state.reply.lock().await = UpstreamReply::Stream {
        chunks: vec![bytes[..7].to_vec(), bytes[7..].to_vec()],
        stall: false,
    };
    let raw=br#"{ "model":"claude-fixture","messages":[{"role":"user","content":[{"type":"text","text":"hi","cache_control":{"type":"ephemeral"}}]}],"thinking":{"type":"enabled","budget_tokens":16},"stream":true,"max_tokens":32,"opaque": [1,2] }"#.to_vec();
    // Claude's x-api-key carries the Hearth grant; it must never reach upstream.
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/messages?beta=true")
        .header("x-api-key", &token)
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "thinking-test")
        .header("anthropic-opaque", "preserved")
        .header("content-type", "application/json")
        .body(Body::from(raw.clone()))
        .unwrap();
    req.headers_mut()
        .append("anthropic-beta", "second-beta".parse().unwrap());
    let response = proxy.router().oneshot(req).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count_status, StatusCode::OK);
    assert_eq!(&count_reply[..], br#"{"input_tokens":10}"#);
    assert_eq!(
        count_ledger,
        (0, 0),
        "count_tokens is bounded metadata, never fabricated model usage"
    );
    assert_eq!(&body[..], bytes);
    let seen = upstream.seen().await;
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].uri, "/v1/messages/count_tokens?beta=true");
    assert_eq!(seen[0].body, count_body);
    assert_eq!(seen[1].body, raw);
    assert_eq!(seen[1].uri, "/v1/messages?beta=true");
    assert_eq!(seen[1].headers["x-api-key"], "upstream-test-secret");
    assert!(seen[1].headers.get("authorization").is_none());
    assert_eq!(seen[1].headers["anthropic-opaque"], "preserved");
    assert_eq!(seen[1].headers.get_all("anthropic-beta").iter().count(), 2);
    let row=f.db.connect().await.query_one("SELECT input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_micros FROM model_calls WHERE thread_id=$1",&[&f.thread]).await.unwrap();
    assert_eq!(
        (
            row.get::<_, Option<i64>>(0),
            row.get::<_, Option<i64>>(1),
            row.get::<_, Option<i64>>(2),
            row.get::<_, Option<i64>>(3),
            row.get::<_, Option<i64>>(4)
        ),
        (Some(10), Some(5), Some(3), Some(2), Some(25))
    );
    assert_eq!(f.counts().await, (1, 1));
    f.db.drop_db().await;
}

#[tokio::test]
async fn upstream_error_body_status_and_retry_after_are_forwarded_without_retry() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", "7".parse().unwrap());
    headers.insert("content-type", "application/json".parse().unwrap());
    let raw = br#"{"error":{"type":"rate_limit_error","message":"upstream exact"}}"#.to_vec();
    let mut upstream = Upstream::start(UpstreamReply::Fixed {
        status: StatusCode::TOO_MANY_REQUESTS,
        headers,
        body: raw.clone(),
    })
    .await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let retry = response.headers().get("retry-after").cloned();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let db = f.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_proxy_settlement() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'test settlement rejection'; END $$; CREATE TRIGGER reject_proxy_settlement BEFORE INSERT ON gateway_finalizations FOR EACH ROW EXECUTE FUNCTION reject_proxy_settlement();").await.unwrap();
    let broken = send(&proxy, &token, "POST", "/v1/responses", request(), &[])
        .await
        .into_body()
        .collect()
        .await;
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(retry.unwrap(), "7");
    assert_eq!(&body[..], raw);
    assert_eq!(
        upstream.seen().await.len(),
        2,
        "two explicit HTTP requests are each forwarded once"
    );
    assert!(
        broken.is_err(),
        "failed accounting cannot be hidden behind clean body EOF"
    );
    assert_eq!(report.completed, 2);
    assert_eq!(report.accounting_failures, 1);
    assert!(
        report
            .receipts
            .iter()
            .any(|r| r.end == GatewayCallEnd::AccountingError && r.accounting_error)
    );
    let row=f.db.connect().await.query_one("SELECT f.kind,f.charged_micros,r.reserved_micros FROM gateway_finalizations f JOIN gateway_reservations r ON r.id=f.reservation_id WHERE r.thread_id=$1",&[&f.thread]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "unknown");
    assert_eq!(row.get::<_, i64>(1), row.get::<_, i64>(2));
    f.db.drop_db().await;
}

#[tokio::test]
async fn invalid_identity_model_api_body_and_budget_never_admit_upstream_work() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let mut config = limits();
    config.responses_body_bytes = 1024;
    let (proxy, token) = f.proxy(&upstream, ModelApi::OpenaiResponses, config).await;
    let valid = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    assert_eq!(valid.status(), StatusCode::OK);
    let _ = valid.into_body().collect().await.unwrap();
    let accounting = GatewayAccounting::new(f.db.pool.clone(), "control-tests").unwrap();
    let wrong_machine = GatewayProxy::for_machine(
        Uuid::new_v4(),
        f.grants(),
        accounting.clone(),
        Models::from_config(
            &[f.config(&upstream, ModelApi::OpenaiResponses)],
            None,
            None,
        )
        .unwrap(),
        limits(),
    )
    .unwrap();
    let denied = send(
        &wrong_machine,
        &token,
        "POST",
        "/v1/responses",
        request(),
        &[("x-hearth-machine", &f.machine.to_string())],
    )
    .await;
    let wrong_machine_status = denied.status();
    let _ = denied.into_body().collect().await;
    wrong_machine.shutdown().await.unwrap();
    assert_eq!(
        wrong_machine_status,
        StatusCode::UNAUTHORIZED,
        "headers cannot override immutable accepting-machine identity"
    );
    let wrong_api = GatewayProxy::for_machine(
        f.machine,
        f.grants(),
        accounting.clone(),
        Models::from_config(
            &[f.config(&upstream, ModelApi::AnthropicMessages)],
            None,
            None,
        )
        .unwrap(),
        limits(),
    )
    .unwrap();
    let denied = send(
        &wrong_api,
        &token,
        "POST",
        "/v1/messages",
        br#"{"model":"claude-fixture"}"#.to_vec(),
        &[],
    )
    .await;
    let wrong_api_status = denied.status();
    let _ = denied.into_body().collect().await;
    wrong_api.shutdown().await.unwrap();
    assert_eq!(
        wrong_api_status,
        StatusCode::FORBIDDEN,
        "current model configuration cannot change the immutable binding wire API"
    );
    for (grant, path, body, expected) in [
        (
            "untrusted",
            "/v1/responses",
            request(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            token.as_str(),
            "/v1/responses",
            br#"{"model":"other","stream":true}"#.to_vec(),
            StatusCode::FORBIDDEN,
        ),
        (
            token.as_str(),
            "/v1/messages",
            br#"{"model":"native-fixture"}"#.to_vec(),
            StatusCode::FORBIDDEN,
        ),
        (
            token.as_str(),
            "/v1/responses",
            vec![b'x'; 1025],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let response = send(
            &proxy,
            grant,
            "POST",
            path,
            body,
            &[("x-hearth-machine", &f.machine.to_string())],
        )
        .await;
        assert_eq!(response.status(), expected);
        let _ = response.into_body().collect().await;
    }
    accounting
        .set_limit(
            &Principal::User {
                id: f.person,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            f.team,
            Some(f.person),
            0,
        )
        .await
        .unwrap();
    let denied = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = denied.status();
    let bytes = denied.into_body().collect().await.unwrap().to_bytes();
    finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["error"]["code"], "insufficient_quota");
    assert_eq!(upstream.seen().await.len(), 1);
    assert_eq!(f.counts().await, (1, 1));
    f.db.drop_db().await;
}

#[tokio::test]
async fn downstream_drop_cancels_and_joins_upstream_without_refunding_unknown_usage() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(UpstreamReply::Stream {
        chunks: vec![b": ready\n\n".to_vec()],
        stall: true,
    })
    .await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let mut body = response.into_body();
    let first = tokio::time::timeout(Duration::from_secs(3), body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(body);
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&first.into_data().unwrap()[..], b": ready\n\n");
    assert_eq!(report.completed, 1);
    assert_eq!(report.accounting_failures, 0);
    assert!(
        report
            .receipts
            .iter()
            .any(|r| r.end == GatewayCallEnd::Cancelled)
    );
    assert!(
        *upstream.state.closed.borrow() > 0,
        "actual upstream response stream was dropped"
    );
    let row=f.db.connect().await.query_one("SELECT kind,charged_micros,reserved_micros FROM gateway_finalizations f JOIN gateway_reservations r ON r.id=f.reservation_id WHERE r.thread_id=$1",&[&f.thread]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "unknown");
    assert_eq!(row.get::<_, i64>(1), row.get::<_, i64>(2));
    f.db.drop_db().await;
}

#[tokio::test]
async fn silent_stream_revocation_closes_without_waiting_for_another_upstream_chunk() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(UpstreamReply::Stream {
        chunks: vec![b": ready\n\n".to_vec()],
        stall: true,
    })
    .await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let mut body = response.into_body();
    let _ = body.frame().await;
    f.db.connect()
        .await
        .execute(
            "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(1), body.collect()).await;
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        closed.is_ok(),
        "authority polling must run independently of chunk receipt"
    );
    assert!(
        report
            .receipts
            .iter()
            .any(|r| r.end == GatewayCallEnd::Revoked)
    );
    assert_eq!(f.counts().await, (1, 1));
    f.db.drop_db().await;
}

#[tokio::test]
async fn idle_timeout_is_bounded_and_metadata_routes_remain_grant_bound_without_model_ledger() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(UpstreamReply::Stream {
        chunks: vec![b": ready\n\n".to_vec()],
        stall: true,
    })
    .await;
    let mut config = limits();
    config.idle_timeout = Duration::from_secs(1);
    let (proxy, token) = f.proxy(&upstream, ModelApi::OpenaiResponses, config).await;
    let hello = send(&proxy, &token, "HEAD", "/api/hello", vec![], &[]).await;
    let hello_status = hello.status();
    let _ = hello.into_body().collect().await;
    let models = send(
        &proxy,
        &token,
        "GET",
        "/v1/models?client_version=fixture",
        vec![],
        &[],
    )
    .await;
    let models_status = models.status();
    let model_bytes = models.into_body().collect().await.unwrap().to_bytes();
    let no_grant = send(&proxy, "invalid", "GET", "/v1/models", vec![], &[]).await;
    let unauthorized = no_grant.status();
    let _ = no_grant.into_body().collect().await;
    let before = f.counts().await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let closed = tokio::time::timeout(Duration::from_secs(3), response.into_body().collect()).await;
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(hello_status, StatusCode::OK);
    assert_eq!(models_status, StatusCode::OK);
    assert_eq!(unauthorized, StatusCode::UNAUTHORIZED);
    let models: Value = serde_json::from_slice(&model_bytes).unwrap();
    assert_eq!(models["data"].as_array().unwrap().len(), 1);
    assert_eq!(models["data"][0]["id"], "native-fixture");
    assert_eq!(before, (0, 0));
    assert_eq!(status, StatusCode::OK);
    assert!(closed.is_ok());
    assert!(
        report
            .receipts
            .iter()
            .any(|r| r.end == GatewayCallEnd::Idle)
    );
    assert_eq!(upstream.seen().await.len(), 1);
    f.db.drop_db().await;
}

#[tokio::test]
async fn repeated_idempotency_key_is_not_permission_to_forward_or_create_a_second_ledger_row() {
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let headers = [("idempotency-key", "fixture-stable-attempt")];
    let first = send(&proxy, &token, "POST", "/v1/responses", request(), &headers).await;
    let first_status = first.status();
    let _ = first.into_body().collect().await.unwrap();
    let second = send(&proxy, &token, "POST", "/v1/responses", request(), &headers).await;
    let second_status = second.status();
    let _ = second.into_body().collect().await;
    finish(&proxy, &mut upstream).await;
    assert_eq!(first_status, StatusCode::OK);
    assert_eq!(second_status, StatusCode::CONFLICT);
    assert_eq!(upstream.seen().await.len(), 1);
    assert_eq!(f.counts().await, (1, 1));
    f.db.drop_db().await;
}

#[tokio::test]
async fn redirects_and_ambient_proxy_settings_cannot_leak_an_upstream_key() {
    // Override environment only in a test-owned child process; no unsafe or
    // process-global mutation while other tests run.
    if std::env::var_os("HEARTH_PROXY_ENV_CHILD").is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "redirects_and_ambient_proxy_settings_cannot_leak_an_upstream_key",
                "--nocapture",
            ])
            .env("HEARTH_PROXY_ENV_CHILD", "1")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env("NO_PROXY", "")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "isolated proxy-environment regression failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut catcher = Upstream::start(completed()).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        "location",
        format!("{}/capture", catcher.url).parse().unwrap(),
    );
    let mut upstream = Upstream::start(UpstreamReply::Fixed {
        status: StatusCode::TEMPORARY_REDIRECT,
        headers,
        body: b"redirect-exact".to_vec(),
    })
    .await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let response = send(&proxy, &token, "POST", "/v1/responses", request(), &[]).await;
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    finish(&proxy, &mut upstream).await;
    catcher.close().await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(&bytes[..], b"redirect-exact");
    assert_eq!(upstream.seen().await.len(), 1);
    assert!(catcher.seen().await.is_empty());
    f.db.drop_db().await;
}

#[tokio::test]
async fn compressed_request_copy_is_bounded_and_original_bytes_are_forwarded_with_strict_frame_consumption()
 {
    // A regression in header prevalidation must fail this test without risking
    // the shared VM. Cap the test-owned child's address space before exec.
    if std::env::var_os("HEARTH_ZSTD_BOUND_CHILD").is_none() {
        let result = Command::new("/usr/bin/prlimit")
            .args(["--as=1073741824", "--"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "compressed_request_copy_is_bounded_and_original_bytes_are_forwarded_with_strict_frame_consumption", "--nocapture"])
            .env("HEARTH_ZSTD_BOUND_CHILD", "1")
            .output().unwrap();
        assert!(
            result.status.success(),
            "isolated bounded decoder regression failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let f = fixture(ModelApi::OpenaiResponses).await;
    let mut upstream = Upstream::start(completed()).await;
    let (proxy, token) = f
        .proxy(&upstream, ModelApi::OpenaiResponses, limits())
        .await;
    let raw=serde_json::to_vec(&json!({"model":"native-fixture","input":"repeat ".repeat(2000),"stream":true,"max_output_tokens":32})).unwrap();
    let compressed = ruzstd::encoding::compress_to_vec(
        raw.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    assert!(
        compressed.len() < raw.len() / 2,
        "fixture must contain actual compressed blocks"
    );
    let response = send(
        &proxy,
        &token,
        "POST",
        "/v1/responses",
        compressed.clone(),
        &[("content-encoding", "zstd")],
    )
    .await;
    let status = response.status();
    let _ = response.into_body().collect().await.unwrap();
    let mut trailing = compressed.clone();
    trailing.extend(b"junk");
    let mut multiple = compressed.clone();
    multiple.extend_from_slice(&compressed);
    let reserved_flag = vec![0x28, 0xb5, 0x2f, 0xfd, 0x28, 0x00, 0x01, 0x00, 0x00];
    let dictionary = vec![0x28, 0xb5, 0x2f, 0xfd, 0x21, 0x01, 0x00, 0x01, 0x00, 0x00];
    for bytes in [trailing, multiple, reserved_flag, dictionary] {
        let denied = send(
            &proxy,
            &token,
            "POST",
            "/v1/responses",
            bytes,
            &[("content-encoding", "zstd")],
        )
        .await;
        assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
        let _ = denied.into_body().collect().await;
    }
    // A tiny input declares a 3.75 TiB decoder window. It must be refused
    // BEFORE the third-party decoder's initial allocation.
    let oversized = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0xff, 0x01, 0x00, 0x00];
    let denied = send(
        &proxy,
        &token,
        "POST",
        "/v1/responses",
        oversized,
        &[("content-encoding", "zstd")],
    )
    .await;
    let oversized_status = denied.status();
    let _ = denied.into_body().collect().await;
    let expanded = vec![b'x'; 2 * 1024 * 1024 + 1];
    let expanded_wire = ruzstd::encoding::compress_to_vec(
        expanded.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let expanded = send(
        &proxy,
        &token,
        "POST",
        "/v1/responses",
        expanded_wire,
        &[("content-encoding", "zstd")],
    )
    .await;
    let expanded_status = expanded.status();
    let _ = expanded.into_body().collect().await;
    let report = finish(&proxy, &mut upstream).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(oversized_status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(expanded_status, StatusCode::PAYLOAD_TOO_LARGE);
    let seen = upstream.seen().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body, compressed);
    assert_eq!(seen[0].headers["content-encoding"], "zstd");
    assert_eq!(report.completed, 1);
    assert_eq!(report.accounting_failures, 0);
    f.db.drop_db().await;
}
