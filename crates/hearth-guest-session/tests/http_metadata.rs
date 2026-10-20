use hearth_guest_session::*;
use serde_json::json;
use sha2::{Digest, Sha256};
fn headers(body: &[u8]) -> Vec<(String, Vec<u8>)> {
    [
        ("Host", "root.fixture".to_owned()),
        ("Content-Length", body.len().to_string()),
        ("Authorization", "Bearer public-fixture".into()),
        ("X-API-Key", "public-api-fixture".into()),
        ("Content-Type", "application/json".into()),
        ("Content-Encoding", "identity".into()),
        ("Idempotency-Key", "public-retry".into()),
        ("Anthropic-Version", "2023-06-01".into()),
        ("Anthropic-Beta", "tools-public-fixture".into()),
        ("X-Stainless-Package-Version", "0.3.302".into()),
        ("Connection", "keep-alive".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value.into_bytes()))
    .collect()
}
fn observe(headers: &[(String, Vec<u8>)], body: &[u8]) -> Result<RootGatewayRequest, Error> {
    RootGatewayRequest::from_http("POST", "/v1/messages?retry=0", headers, body)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn domain_hash(domain: &[u8], value: serde_json::Value) -> String {
    let mut bytes = domain.to_vec();
    bytes.extend(serde_json::to_vec(&value).unwrap());
    format!("{:x}", Sha256::digest(bytes))
}
#[test]
fn shared_http_metadata_covers_both_credentials_all_end_to_end_headers_and_exact_body() {
    let body = b"{\"message\":\"public fixture\"}";
    let input = headers(body);
    let observed = observe(&input, body).expect("bounded shared parsed-HTTP metadata");
    assert_eq!(observed.method, "POST");
    assert_eq!(observed.path, "/v1/messages?retry=0");
    assert_eq!(observed.body_sha256, format!("{:x}", Sha256::digest(body)));
    let credentials = json!([
        ["authorization", hex(b"Bearer public-fixture")],
        ["x-api-key", hex(b"public-api-fixture")]
    ]);
    assert_eq!(
        observed.authorization_sha256,
        domain_hash(
            b"hearth.guest-session.gateway.credentials.v1\0",
            credentials
        )
    );
    let mut expected: Vec<_> = input
        .iter()
        .filter(|(name, _)| {
            !matches!(
                name.to_ascii_lowercase().as_str(),
                "host" | "content-length" | "connection"
            )
        })
        .map(|(name, value)| (name.to_ascii_lowercase(), hex(value)))
        .collect();
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        observed.headers_sha256,
        domain_hash(
            b"hearth.guest-session.gateway.headers.v1\0",
            serde_json::to_value(expected).unwrap()
        )
    );
    let mut reordered = input.clone();
    reordered.reverse();
    for (name, _) in &mut reordered {
        *name = name.to_ascii_uppercase();
    }
    assert_eq!(observe(&reordered, body).unwrap(), observed);
    let mut transport = input.clone();
    transport.retain(|(name, _)| name != "Content-Length");
    for (name, value) in &mut transport {
        if name == "Host" {
            *value = b"fixed.changed.host".to_vec();
        }
        if name == "Connection" {
            *value = b"close".to_vec();
        }
    }
    assert_eq!(observe(&transport, body).unwrap(), observed);
    for name in [
        "Authorization",
        "X-API-Key",
        "Idempotency-Key",
        "Anthropic-Version",
        "Anthropic-Beta",
        "X-Stainless-Package-Version",
        "Content-Type",
        "Content-Encoding",
    ] {
        let mut changed = input.clone();
        let (_, value) = changed.iter_mut().find(|(key, _)| key == name).unwrap();
        value.push(b'x');
        let changed = observe(&changed, body).unwrap();
        assert_ne!(
            changed.headers_sha256, observed.headers_sha256,
            "signed end-to-end {name}"
        );
        if matches!(name, "Authorization" | "X-API-Key") {
            assert_ne!(
                changed.authorization_sha256, observed.authorization_sha256,
                "both credential values bound"
            );
        } else {
            assert_eq!(changed.authorization_sha256, observed.authorization_sha256);
        }
    }
    let mut unknown = input.clone();
    unknown.push(("X-Other-End-To-End".into(), b"public-extra".to_vec()));
    assert_ne!(
        observe(&unknown, body).unwrap().headers_sha256,
        observed.headers_sha256
    );
    let mut absent = input.clone();
    absent.retain(|(name, _)| name != "X-API-Key");
    let absent_digest = observe(&absent, body).unwrap().authorization_sha256;
    absent.push(("X-API-Key".into(), Vec::new()));
    assert_ne!(
        observe(&absent, body).unwrap().authorization_sha256,
        absent_digest,
        "missing is distinct from empty"
    );
}
#[test]
fn shared_http_metadata_refuses_ambiguous_framing_credentials_and_workload_root_headers() {
    let body = b"{}";
    let input = headers(body);
    observe(&input, body).expect("valid baseline");
    for (name, value) in [
        ("authorization", b"other".as_slice()),
        ("x-api-key", b"other".as_slice()),
        ("content-length", b"2".as_slice()),
        ("idempotency-key", b"other".as_slice()),
        ("x-hearth-root-receipt", b"forged".as_slice()),
        ("transfer-encoding", b"chunked".as_slice()),
        ("te", b"trailers".as_slice()),
        ("trailer", b"x-checksum".as_slice()),
        ("upgrade", b"websocket".as_slice()),
        ("bad name", b"value".as_slice()),
    ] {
        let mut invalid = input.clone();
        invalid.push((name.into(), value.to_vec()));
        assert!(observe(&invalid, body).is_err(), "reject {name}");
    }
    let mut unsupported = input.clone();
    unsupported.retain(|(name, _)| name != "Content-Length");
    unsupported.push(("Transfer-Encoding".into(), b"identity".to_vec()));
    assert!(
        observe(&unsupported, body).is_err(),
        "no unsupported transfer coding even without CL"
    );
    for (name, value) in [
        ("Connection", b"authorization".as_slice()),
        ("Connection", b"keep-alive, x-api-key".as_slice()),
        (
            "Authorization",
            b"Bearer fixture\r\nInjected: true".as_slice(),
        ),
        ("Content-Length", b"3".as_slice()),
    ] {
        let mut invalid = input.clone();
        let (_, old) = invalid.iter_mut().find(|(key, _)| key == name).unwrap();
        *old = value.to_vec();
        assert!(observe(&invalid, body).is_err(), "reject {name} ambiguity");
    }
    let mut oversized = input.clone();
    oversized.push(("X-Too-Large".into(), vec![b'x'; 8193]));
    assert!(observe(&oversized, body).is_err());
    let excessive: Vec<_> = (0..129)
        .map(|n| (format!("x-header-{n}"), Vec::new()))
        .collect();
    assert!(observe(&excessive, body).is_err());
}
