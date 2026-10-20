use super::*;
use crate::{
    Error,
    gateway_accounting::{AccountingScope, Admission},
    models::{Model, ModelKind},
};
use hearth_provider_registry::ModelApi;
use sha2::{Digest, Sha256};

pub(super) struct Route {
    pub model: Arc<Model>,
    pub base: url::Url,
    key: Option<axum::http::HeaderValue>,
}
impl Route {
    pub fn new(model: Arc<Model>) -> Result<Self> {
        let base = url::Url::parse(&model.config.base_url)
            .map_err(|_| Error::Invalid("invalid native gateway upstream URL".into()))?;
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(Error::Invalid(
                "native gateway upstream must be a fixed HTTP(S) origin and path".into(),
            ));
        }
        let key = model
            .config
            .key_file
            .as_ref()
            .map(|path| load_key(path))
            .transpose()?;
        Ok(Self { model, base, key })
    }
    fn api(&self) -> ModelApi {
        match self.model.config.kind {
            ModelKind::Anthropic => ModelApi::AnthropicMessages,
            ModelKind::OpenaiResponses => ModelApi::OpenaiResponses,
            ModelKind::OpenaiCompatible => ModelApi::OpenaiChatCompletions,
        }
    }
}
#[derive(Clone, Copy)]
enum Endpoint {
    Messages,
    Responses,
    Count,
    Hello,
    Models,
}
impl Endpoint {
    fn parse(method: &axum::http::Method, path: &str) -> Option<Self> {
        match (method.as_str(), path) {
            ("POST", "/v1/messages") => Some(Self::Messages),
            ("POST", "/v1/responses") => Some(Self::Responses),
            ("POST", "/v1/messages/count_tokens") => Some(Self::Count),
            ("HEAD", "/api/hello") => Some(Self::Hello),
            ("GET", "/v1/models") => Some(Self::Models),
            _ => None,
        }
    }
    fn anthropic(self) -> bool {
        matches!(self, Self::Messages | Self::Count)
    }
}
pub(super) fn failure(status: StatusCode, anthropic: bool) -> Response<Body> {
    let kind = if status == StatusCode::TOO_MANY_REQUESTS {
        "insufficient_quota"
    } else if status == StatusCode::UNAUTHORIZED {
        "authentication_error"
    } else if status == StatusCode::FORBIDDEN {
        "permission_error"
    } else {
        "gateway_error"
    };
    let value = if anthropic {
        serde_json::json!({"type":"error","error":{"type":kind,"message":"Hearth gateway request refused"}})
    } else {
        serde_json::json!({"error":{"type":kind,"code":kind,"message":"Hearth gateway request refused"}})
    };
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .expect("fixed error response")
}

pub(super) async fn run(
    context: Context,
    command: Command,
    global: watch::Receiver<bool>,
) -> Option<GatewayCallReceipt> {
    let Command {
        request,
        respond,
        cancel,
        mut control,
    } = command;
    control.global = global;
    let (parts, body) = request.into_parts();
    let Some(endpoint) = Endpoint::parse(&parts.method, parts.uri.path()) else {
        let _ = respond.send(failure(StatusCode::NOT_FOUND, false));
        return None;
    };
    let anthropic = endpoint.anthropic();
    macro_rules! refuse {
        ($status:expr) => {{
            let _ = respond.send(failure($status, anthropic));
            return None;
        }};
    }
    if parts.headers.iter().fold(0_usize, |sum, (name, value)| {
        sum.saturating_add(name.as_str().len())
            .saturating_add(value.len())
    }) > 64 * 1024
    {
        refuse!(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    }
    let token = match bearer(&parts.headers, anthropic) {
        Some(token) => token,
        None => refuse!(StatusCode::UNAUTHORIZED),
    };
    let scope = match control
        .stage(context.grants.verify(&token, context.machine))
        .await
    {
        Ok(Ok(scope)) => scope,
        Ok(Err(Error::Internal(_))) | Err(_) => refuse!(StatusCode::SERVICE_UNAVAILABLE),
        _ => refuse!(StatusCode::UNAUTHORIZED),
    };
    drop(token);
    let Some(route) = context.routes.get(&scope.scope().model_route).cloned() else {
        refuse!(StatusCode::FORBIDDEN);
    };
    if route.api() != scope.model_api()
        || !matches!(
            scope.model_api(),
            ModelApi::OpenaiResponses | ModelApi::AnthropicMessages
        )
        || (matches!(endpoint, Endpoint::Messages | Endpoint::Count)
            && scope.model_api() != ModelApi::AnthropicMessages)
        || (matches!(endpoint, Endpoint::Responses)
            && scope.model_api() != ModelApi::OpenaiResponses)
    {
        refuse!(StatusCode::FORBIDDEN);
    }
    match endpoint {
        Endpoint::Hello => {
            let _ = respond.send(Response::new(Body::empty()));
            return None;
        }
        Endpoint::Models => {
            let value = serde_json::json!({"object":"list","data":[{"id":route.model.config.model,"object":"model"}]});
            let _ = respond.send(
                Response::builder()
                    .header("content-type", "application/json")
                    .body(Body::from(value.to_string()))
                    .expect("fixed models response"),
            );
            return None;
        }
        _ => {}
    }
    let limit = if anthropic {
        context.limits.messages_body_bytes
    } else {
        context.limits.responses_body_bytes
    };
    let raw = match control.stage(axum::body::to_bytes(body, limit)).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => refuse!(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => refuse!(StatusCode::REQUEST_TIMEOUT),
    };
    let decoded = match encoding::inspect(&parts.headers, &raw, &context.limits) {
        Ok(bytes) => bytes,
        Err(status) => refuse!(status),
    };
    let value = match encoding::object(&decoded) {
        Ok(value) => value,
        Err(status) => refuse!(status),
    };
    if value.get("model").and_then(|model| model.as_str())
        != Some(route.model.config.model.as_str())
    {
        refuse!(StatusCode::FORBIDDEN);
    }
    let request_id = match attempt_id(&parts.headers, &scope) {
        Ok(id) => id,
        Err(status) => refuse!(status),
    };
    let reservation = if matches!(endpoint, Endpoint::Count) {
        None
    } else {
        let amount = match pricing::reservation(&route.model, &value) {
            Ok(amount) => amount,
            Err(status) => refuse!(status),
        };
        match control
            .stage(context.accounting.reserve(
                &scope,
                request_id,
                amount,
                context.limits.idle_timeout,
            ))
            .await
        {
            Ok(Ok(Admission::Reserved(reservation))) if reservation.fresh() => Some(reservation),
            Ok(Ok(Admission::Reserved(_))) => refuse!(StatusCode::CONFLICT),
            Ok(Ok(Admission::Refused(_))) => refuse!(if anthropic {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::TOO_MANY_REQUESTS
            }),
            Ok(Err(Error::Conflict(_))) => refuse!(StatusCode::CONFLICT),
            Ok(Err(Error::Denied(_))) => refuse!(StatusCode::UNAUTHORIZED),
            _ => {
                // A cancelled/failed commit acknowledgement cannot prove that
                // no reservation was retained. Recovery owns that uncertainty.
                let _ = respond.send(failure(StatusCode::SERVICE_UNAVAILABLE, anthropic));
                return Some(GatewayCallReceipt {
                    request: request_id,
                    end: GatewayCallEnd::AccountingError,
                    finalization: None,
                    accounting_error: true,
                });
            }
        }
    };
    let mut target = route.base.clone();
    let suffix = match endpoint {
        Endpoint::Messages => "messages",
        Endpoint::Responses => "responses",
        Endpoint::Count => "messages/count_tokens",
        _ => unreachable!(),
    };
    target.set_path(&format!(
        "{}/{}",
        route.base.path().trim_end_matches('/'),
        suffix
    ));
    target.set_query(parts.uri.query());
    let mut headers = end_to_end(&parts.headers, true);
    if let Some(key) = &route.key {
        if anthropic {
            headers.insert("x-api-key", key.clone());
        } else {
            let mut bearer = axum::http::HeaderValue::from_str(&format!(
                "Bearer {}",
                key.to_str().expect("validated header value")
            ))
            .expect("validated bearer value");
            bearer.set_sensitive(true);
            headers.insert("authorization", bearer);
        }
    }
    let mut guard = stream::Guard::new(
        control,
        scope,
        context.accounting.clone(),
        reservation,
        &context.limits,
    );
    let send = context
        .client
        .request(parts.method, target)
        .headers(headers)
        .body(raw)
        .send();
    let response = match guard.race(send).await {
        Ok(Ok(response)) => response,
        result => {
            let reason = match result {
                Err(reason) => reason,
                _ => GatewayCallEnd::UpstreamError,
            };
            let receipt = stream::finalize(&guard, request_id, reason, None).await;
            let status = match reason {
                GatewayCallEnd::Idle => StatusCode::GATEWAY_TIMEOUT,
                GatewayCallEnd::Revoked => StatusCode::UNAUTHORIZED,
                GatewayCallEnd::AccountingError => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::BAD_GATEWAY,
            };
            let _ = respond.send(failure(status, anthropic));
            return receipt;
        }
    };
    stream::forward(
        response,
        respond,
        cancel,
        guard,
        route.model.clone(),
        request_id,
    )
    .await
}

fn bearer(headers: &HeaderMap, anthropic: bool) -> Option<String> {
    let auth: Vec<_> = headers.get_all("authorization").iter().collect();
    let api: Vec<_> = headers.get_all("x-api-key").iter().collect();
    if auth.len() > 1 || api.len() > 1 {
        return None;
    }
    let auth = auth
        .first()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let token = if anthropic {
        api.first().and_then(|value| value.to_str().ok()).or(auth)
    } else {
        auth
    }?;
    if token.is_empty() || token.len() > 16 * 1024 {
        None
    } else {
        Some(token.to_owned())
    }
}
fn attempt_id(
    headers: &HeaderMap,
    scope: &AccountingScope,
) -> std::result::Result<Uuid, StatusCode> {
    let values: Vec<_> = headers.get_all("idempotency-key").iter().collect();
    if values.len() > 1 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(value) = values.first() else {
        return Ok(Uuid::new_v4());
    };
    let key = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
    if key.is_empty() || key.len() > 200 || key.chars().any(char::is_control) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut digest = Sha256::new();
    digest.update(b"hearth-native-gateway-attempt/v1\0");
    digest.update(scope.scope().session.as_bytes());
    digest.update(key.as_bytes());
    let digest = digest.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    Ok(Uuid::from_bytes(id))
}
pub(super) fn end_to_end(headers: &HeaderMap, request: bool) -> HeaderMap {
    let nominated: Vec<String> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .collect();
    let mut output = HeaderMap::new();
    for (name, value) in headers {
        let text = name.as_str();
        if matches!(
            text,
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "content-length"
        ) || nominated.iter().any(|item| item == text)
            || (request
                && (matches!(text, "authorization" | "x-api-key" | "cookie" | "host")
                    || text.starts_with("x-hearth-")))
        {
            continue;
        }
        output.append(name.clone(), value.clone());
    }
    output
}

#[cfg(target_os = "linux")]
fn load_key(path: &std::path::Path) -> Result<axum::http::HeaderValue> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let invalid = || Error::Invalid("upstream key must be an explicit protected file".into());
    if !path.is_absolute() {
        return Err(invalid());
    }
    let uid = std::fs::metadata("/proc/self")
        .map_err(|_| invalid())?
        .uid();
    let expected = std::fs::symlink_metadata(path).map_err(|_| invalid())?;
    let parent =
        std::fs::symlink_metadata(path.parent().ok_or_else(invalid)?).map_err(|_| invalid())?;
    if !parent.is_dir() || parent.mode() & 0o022 != 0 || (parent.uid() != 0 && parent.uid() != uid)
    {
        return Err(invalid());
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x20000 | 0x800)
        .open(path)
        .map_err(|_| invalid())?;
    let actual = file.metadata().map_err(|_| invalid())?;
    if !actual.is_file()
        || !expected.is_file()
        || actual.dev() != expected.dev()
        || actual.ino() != expected.ino()
        || actual.mode() & 0o777 != 0o600
        || (actual.uid() != 0 && actual.uid() != uid)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > 8192 {
        return Err(invalid());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?.trim();
    if text.is_empty() {
        return Err(invalid());
    }
    let mut value = axum::http::HeaderValue::from_str(text).map_err(|_| invalid())?;
    value.set_sensitive(true);
    Ok(value)
}
#[cfg(not(target_os = "linux"))]
fn load_key(_: &std::path::Path) -> Result<axum::http::HeaderValue> {
    Err(Error::Invalid(
        "upstream protected key loading is qualified on Linux only".into(),
    ))
}
