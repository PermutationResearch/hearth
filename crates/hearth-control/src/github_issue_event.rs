//! Authentication and matching for GitHub issue-label deliveries.

#[derive(Debug, PartialEq, Eq)]
pub struct IssueEvent {
    pub number: u64,
    pub repository: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DeliveryError {
    InvalidSignature,
    InvalidPayload,
}

/// Authenticate first; only authenticated deliveries can become issue events.
pub fn authenticated_issue_event(
    secret: &[u8],
    signature: &str,
    event: &str,
    body: &[u8],
    repository_id: u64,
    label: &str,
) -> Result<Option<IssueEvent>, DeliveryError> {
    if !verify_signature(secret, body, signature) {
        return Err(DeliveryError::InvalidSignature);
    }
    issue_event(event, body, repository_id, label).map_err(|_| DeliveryError::InvalidPayload)
}

/// Verify the raw bytes before parsing; GitHub sends a hex-encoded HMAC-SHA256.
fn verify_signature(secret: &[u8], body: &[u8], signature: &str) -> bool {
    if secret.is_empty() {
        return false;
    }
    let Some(hex) = signature.strip_prefix("sha256=") else {
        return false;
    };
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let mut tag = [0u8; 32];
    for (slot, pair) in tag.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let Ok(pair) = std::str::from_utf8(pair) else {
            return false;
        };
        let Ok(byte) = u8::from_str_radix(pair, 16) else {
            return false;
        };
        *slot = byte;
    }
    ring::hmac::verify(
        &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret),
        body,
        &tag,
    )
    .is_ok()
}

/// Match a GitHub issues/labeled event by immutable repository ID and label.
/// Returned issue data is external input and confers no authority by itself.
fn issue_event(
    event: &str,
    body: &[u8],
    repository_id: u64,
    label: &str,
) -> Result<Option<IssueEvent>, &'static str> {
    if event != "issues" {
        return Ok(None);
    }
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| "invalid JSON")?;
    if value.get("action").and_then(|v| v.as_str()) != Some("labeled") {
        return Ok(None);
    }
    let repository = value.get("repository").ok_or("missing repository")?;
    let id = repository
        .get("id")
        .and_then(|v| v.as_u64())
        .ok_or("invalid repository ID")?;
    let name = value
        .get("label")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .ok_or("missing label")?;
    if id != repository_id || name != label {
        return Ok(None);
    }
    let repository = repository
        .get("full_name")
        .and_then(|v| v.as_str())
        .ok_or("missing repository name")?;
    let (owner, repo) = repository
        .split_once('/')
        .ok_or("invalid repository name")?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid(owner) || !valid(repo) {
        return Err("invalid repository name");
    }
    let number = value
        .get("issue")
        .and_then(|v| v.get("number"))
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .ok_or("invalid issue number")?;
    Ok(Some(IssueEvent {
        number,
        repository: repository.to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(body: &[u8]) -> String {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"test secret");
        let bytes = ring::hmac::sign(&key, body);
        format!(
            "sha256={}",
            bytes
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    }

    #[test]
    fn github_signature_vector_and_modified_payload() {
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert_eq!(
            authenticated_issue_event(
                b"It's a Secret to Everybody",
                sig,
                "ping",
                b"Hello, World!",
                17,
                "triage"
            ),
            Ok(None)
        );
        assert_eq!(
            authenticated_issue_event(
                b"It's a Secret to Everybody",
                sig,
                "ping",
                b"Hello, world!",
                17,
                "triage"
            ),
            Err(DeliveryError::InvalidSignature)
        );
        assert_eq!(
            authenticated_issue_event(b"", sig, "ping", b"Hello, World!", 17, "triage"),
            Err(DeliveryError::InvalidSignature)
        );
        assert_eq!(
            authenticated_issue_event(
                b"It's a Secret to Everybody",
                "sha1=7571",
                "ping",
                b"Hello, World!",
                17,
                "triage"
            ),
            Err(DeliveryError::InvalidSignature)
        );
        assert_eq!(
            authenticated_issue_event(b"wrong secret", sig, "ping", b"Hello, World!", 17, "triage"),
            Err(DeliveryError::InvalidSignature)
        );
    }

    #[test]
    fn matches_only_the_chosen_repository_label_and_issue_event() {
        let body = br#"{"action":"labeled","repository":{"id":17,"full_name":"org/project"},"issue":{"number":42},"label":{"name":"hearth-triage"}}"#;
        let sig = sign(body);
        assert_eq!(
            authenticated_issue_event(b"test secret", &sig, "issues", body, 17, "hearth-triage"),
            Ok(Some(IssueEvent {
                number: 42,
                repository: "org/project".into()
            }))
        );
        assert_eq!(
            authenticated_issue_event(b"test secret", &sig, "issues", body, 18, "hearth-triage"),
            Ok(None)
        );
        assert_eq!(
            authenticated_issue_event(b"test secret", &sig, "issues", body, 17, "other"),
            Ok(None)
        );
        assert_eq!(
            authenticated_issue_event(
                b"test secret",
                &sig,
                "pull_request",
                body,
                17,
                "hearth-triage"
            ),
            Ok(None)
        );
        let unlabeled = br#"{"action":"unlabeled"}"#;
        assert_eq!(
            authenticated_issue_event(
                b"test secret",
                &sign(unlabeled),
                "issues",
                unlabeled,
                17,
                "hearth-triage"
            ),
            Ok(None)
        );
        assert_eq!(
            authenticated_issue_event(
                b"test secret",
                &sign(b"{"),
                "issues",
                b"{",
                17,
                "hearth-triage"
            ),
            Err(DeliveryError::InvalidPayload)
        );
    }

    #[test]
    fn rejects_malformed_matching_events_before_constructing_a_reference() {
        for body in [
            br#"{"action":"labeled","repository":{"id":17,"full_name":"org/project/other"},"issue":{"number":42},"label":{"name":"triage"}}"#.as_slice(),
            br#"{"action":"labeled","repository":{"id":17,"full_name":"org/project"},"issue":{"number":0},"label":{"name":"triage"}}"#.as_slice(),
            br#"{"action":"labeled","repository":{"id":17,"full_name":"org/project"},"issue":{},"label":{"name":"triage"}}"#.as_slice(),
        ] {
            assert_eq!(authenticated_issue_event(b"test secret", &sign(body), "issues", body, 17, "triage"), Err(DeliveryError::InvalidPayload));
        }
    }

    #[test]
    fn unauthenticated_matching_payload_cannot_start_work() {
        let body = br#"{"action":"labeled","repository":{"id":17,"full_name":"org/project"},"issue":{"number":42},"label":{"name":"triage"}}"#;
        let signature = sign(body);
        assert_eq!(
            authenticated_issue_event(b"test secret", &signature, "issues", body, 17, "triage"),
            Ok(Some(IssueEvent {
                number: 42,
                repository: "org/project".into()
            }))
        );
        assert_eq!(
            authenticated_issue_event(b"different", &signature, "issues", body, 17, "triage"),
            Err(DeliveryError::InvalidSignature)
        );
    }
}
