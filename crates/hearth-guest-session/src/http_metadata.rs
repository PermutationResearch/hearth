//! Canonical observations of parsed HTTP fields, shared with the control ingress.
use crate::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 * 1024;
fn name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}
fn field_byte(byte: u8) -> bool {
    byte == b'\t' || (32..=126).contains(&byte) || byte >= 128
}
fn digest<T: serde::Serialize>(domain: &[u8], value: &T) -> Result<String, Error> {
    Ok(format!(
        "{:x}",
        Sha256::digest(crate::lease::canonical(domain, value)?)
    ))
}
pub(crate) fn observe(
    method: &str,
    path: &str,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Result<RootGatewayRequest, Error> {
    if headers.len() > MAX_HEADERS {
        return Err(Error::Invalid("HTTP header count bound"));
    }
    let mut fields = BTreeMap::new();
    let mut total = 0usize;
    for (name, value) in headers {
        total = total
            .checked_add(name.len())
            .and_then(|n| n.checked_add(value.len()))
            .ok_or(Error::Invalid("HTTP header bytes overflow"))?;
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(name_byte)
            || value.len() > 8192
            || !value.iter().copied().all(field_byte)
            || total > MAX_HEADER_BYTES
        {
            return Err(Error::Invalid("bounded parsed HTTP fields required"));
        }
        if fields
            .insert(name.to_ascii_lowercase(), value.as_slice())
            .is_some()
        {
            return Err(Error::Invalid("duplicate HTTP field refused"));
        }
    }
    for name in [
        "x-hearth-root-receipt",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
    ] {
        if fields.contains_key(name) {
            return Err(Error::Invalid(
                "unsupported HTTP framing or root header refused",
            ));
        }
    }
    if let Some(value) = fields.get("connection")
        && !value.eq_ignore_ascii_case(b"close")
        && !value.eq_ignore_ascii_case(b"keep-alive")
    {
        return Err(Error::Invalid("connection-nominated semantics refused"));
    }
    if let Some(value) = fields.get("content-length") {
        let length = std::str::from_utf8(value)
            .ok()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u64>().ok());
        if length != Some(body.len() as u64) {
            return Err(Error::Invalid("HTTP framing length mismatch"));
        }
    }
    let credentials = [
        (
            "authorization",
            fields.get("authorization").map(|v| crate::lease::hex(v)),
        ),
        (
            "x-api-key",
            fields.get("x-api-key").map(|v| crate::lease::hex(v)),
        ),
    ];
    let end_to_end: Vec<_> = fields
        .iter()
        .filter(|(name, _)| !ROOT_GATEWAY_TRANSPORT_HEADERS.contains(&name.as_str()))
        .map(|(name, value)| (name.as_str(), crate::lease::hex(value)))
        .collect();
    let text = |name: &str| -> Result<Option<String>, Error> {
        fields
            .get(name)
            .map(|value| {
                std::str::from_utf8(value)
                    .map(str::to_owned)
                    .map_err(|_| Error::Invalid("UTF-8 HTTP content field required"))
            })
            .transpose()
    };
    let request = RootGatewayRequest {
        method: method.into(),
        path: path.into(),
        body_sha256: format!("{:x}", Sha256::digest(body)),
        authorization_sha256: digest(
            b"hearth.guest-session.gateway.credentials.v1\0",
            &credentials,
        )?,
        headers_sha256: digest(b"hearth.guest-session.gateway.headers.v1\0", &end_to_end)?,
        content_type: text("content-type")?,
        content_encoding: text("content-encoding")?,
    };
    request.validate()?;
    Ok(request)
}
