//! Identity for the provider-visible, cache-stable portion of a model request.
//!
//! This is an observation, not a claim that a provider actually served a cache
//! hit. The full wire-body digest separately binds the dynamic conversation.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheRequestIdentity {
    pub schema: &'static str,
    /// Exact UTF-8 bytes hashed for `prefix_digest`. This is the serialized
    /// stable request projection, including tool schemas and routing scope.
    pub serialized_prefix: String,
    pub prefix_digest: String,
    pub prefix_bytes: usize,
    pub request_digest: String,
    pub tool_count: usize,
}

impl CacheRequestIdentity {
    /// Hash the provider request's stable JSON projection. For custom codecs
    /// without a JSON object and JSON requests without a model, use the full
    /// wire digest as a conservative prefix that changes with every request.
    /// The envelope includes the route and tenant so internal comparisons
    /// never conflate providers or companies with the same prompt text.
    pub fn from_wire_request(
        wire_body: &[u8],
        route: &str,
        company_id: Option<&str>,
    ) -> Result<Self, String> {
        let request_digest = digest(wire_body);
        let request = serde_json::from_slice::<Value>(wire_body).ok();
        let object = request.as_ref().and_then(Value::as_object);
        let model = object
            .and_then(|request| request.get("model"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let mut prefix = object.cloned().unwrap_or_default();
        prefix.remove("messages");
        prefix.remove("input");
        // Transport toggles do not change the cacheable model prefix.
        prefix.remove("stream");
        prefix.remove("stream_options");
        prefix.insert(
            "schema".into(),
            Value::String("hsm.model_cache_prefix.v1".into()),
        );
        prefix.insert("route".into(), Value::String(route.into()));
        prefix.insert(
            "company_id".into(),
            company_id.map_or(Value::Null, |value| Value::String(value.into())),
        );
        // Custom codecs need not expose a `model` member. Bind their full
        // request digest without recording the opaque request bytes in events.
        if let Some(model) = model {
            prefix.insert("model".into(), Value::String(model.into()));
        } else {
            prefix.insert(
                "opaque_request_digest".into(),
                Value::String(request_digest.clone()),
            );
        }
        let tool_count = object
            .and_then(|request| request.get("tools"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        for key in ["messages", "input"] {
            if let Some(messages) = object
                .and_then(|request| request.get(key))
                .and_then(Value::as_array)
            {
                let leading_system = messages
                    .iter()
                    .take_while(|item| {
                        matches!(
                            item.get("role").and_then(Value::as_str),
                            Some("system" | "developer")
                        )
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                prefix.insert(key.into(), Value::Array(leading_system));
            }
        }
        let prefix_bytes =
            serde_json::to_vec(&Value::Object(prefix)).map_err(|error| error.to_string())?;
        Ok(Self {
            schema: "hsm.model_cache_prefix.v1",
            serialized_prefix: String::from_utf8(prefix_bytes.clone())
                .map_err(|error| error.to_string())?,
            prefix_digest: digest(&prefix_bytes),
            prefix_bytes: prefix_bytes.len(),
            request_digest,
            tool_count,
        })
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn identity(
        model: &str,
        system: &str,
        schema: &str,
        tenant: &str,
        user: &str,
    ) -> CacheRequestIdentity {
        let wire = serde_json::to_vec(&json!({
            "model": model,
            "messages": [{"role":"system","content":system},{"role":"user","content":user}],
            "tools": [{"type":"function","function":{"name":"read","parameters":{"type":schema}}}],
            "stream": false,
        }))
        .unwrap();
        CacheRequestIdentity::from_wire_request(&wire, "openai", Some(tenant)).unwrap()
    }

    #[test]
    fn stable_prefix_changes_with_policy_schema_model_or_tenant() {
        let base = identity("m1", "policy v1", "object", "tenant-a", "question one");
        assert_eq!(
            base.prefix_digest,
            identity("m1", "policy v1", "object", "tenant-a", "question two").prefix_digest
        );
        for changed in [
            identity("m1", "policy v2", "object", "tenant-a", "question one"),
            identity("m1", "policy v1", "string", "tenant-a", "question one"),
            identity("m2", "policy v1", "object", "tenant-a", "question one"),
            identity("m1", "policy v1", "object", "tenant-b", "question one"),
        ] {
            assert_ne!(base.prefix_digest, changed.prefix_digest);
        }
        assert_ne!(
            base.request_digest,
            identity("m1", "policy v1", "object", "tenant-a", "question two").request_digest
        );
        assert_eq!(
            base.prefix_digest,
            digest(base.serialized_prefix.as_bytes())
        );
        assert!(base.serialized_prefix.contains("parameters"));
    }

    #[test]
    fn request_identity_preserves_only_the_same_provider_visible_prefix() {
        let request = |model: &str, schema: &str, context: &str, question: &str| {
            serde_json::to_vec(&json!({
                "model": model,
                "messages": [
                    {"role":"system","content":"fixed policy"},
                    {"role":"developer","content":context},
                    {"role":"user","content":question}
                ],
                "tools": [{"type":"function","function":{"name":"read","parameters":{"type":schema}}}],
                "stream": false,
            }))
            .unwrap()
        };
        let first = CacheRequestIdentity::from_wire_request(
            &request("model-a", "object", "scope-a", "turn 1"),
            "xai",
            Some("company-a"),
        )
        .unwrap();
        let same_prefix = CacheRequestIdentity::from_wire_request(
            &request("model-a", "object", "scope-a", "turn 2"),
            "xai",
            Some("company-a"),
        )
        .unwrap();
        assert_eq!(first.prefix_digest, same_prefix.prefix_digest);
        assert_ne!(first.request_digest, same_prefix.request_digest);

        for changed in [
            request("model-b", "object", "scope-a", "turn 2"),
            request("model-a", "string", "scope-a", "turn 2"),
            request("model-a", "object", "scope-b", "turn 2"),
        ] {
            let changed =
                CacheRequestIdentity::from_wire_request(&changed, "xai", Some("company-a"))
                    .unwrap();
            assert_ne!(first.prefix_digest, changed.prefix_digest);
        }
    }

    #[test]
    fn developer_policy_and_response_schema_are_part_of_serialized_prefix() {
        let wire = |developer: &str, response_type: &str| {
            serde_json::to_vec(&json!({
                "model": "m1",
                "messages": [
                    {"role":"system","content":"base"},
                    {"role":"developer","content":developer},
                    {"role":"user","content":"dynamic"}
                ],
                "response_format": {"type":response_type},
            }))
            .unwrap()
        };
        let first = CacheRequestIdentity::from_wire_request(
            &wire("policy 1", "json_object"),
            "openai",
            Some("tenant-a"),
        )
        .unwrap();
        let changed_policy = CacheRequestIdentity::from_wire_request(
            &wire("policy 2", "json_object"),
            "openai",
            Some("tenant-a"),
        )
        .unwrap();
        let changed_format = CacheRequestIdentity::from_wire_request(
            &wire("policy 1", "text"),
            "openai",
            Some("tenant-a"),
        )
        .unwrap();
        assert_ne!(first.prefix_digest, changed_policy.prefix_digest);
        assert_ne!(first.prefix_digest, changed_format.prefix_digest);
    }

    #[test]
    fn opaque_codec_payloads_remain_dispatchable_with_conservative_identity() {
        let first = CacheRequestIdentity::from_wire_request(
            b"custom request one",
            "custom-provider",
            Some("tenant-a"),
        )
        .unwrap();
        let changed_body = CacheRequestIdentity::from_wire_request(
            b"custom request two",
            "custom-provider",
            Some("tenant-a"),
        )
        .unwrap();
        let changed_tenant = CacheRequestIdentity::from_wire_request(
            b"custom request one",
            "custom-provider",
            Some("tenant-b"),
        )
        .unwrap();
        assert_ne!(first.prefix_digest, changed_body.prefix_digest);
        assert_ne!(first.prefix_digest, changed_tenant.prefix_digest);
        assert_eq!(first.tool_count, 0);
        assert!(!first.serialized_prefix.contains("custom request one"));
    }
}
