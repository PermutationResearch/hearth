//! Serving port previews (docs/plans/machine-aware-tools.md, slice 3): the
//! preview hosts, the console's way in, and the forwarding to the guest.
//!
//! A request whose `Host` is `<token>.<preview domain>` never reaches the
//! console's routes ([`dispatch`]). Its preview cookie must stand for a live
//! preview, a live console session and a person who may still view the
//! machine, checked on every request; without one, a page load goes to the
//! console ([`open`]), which mints a one-time code for the person's session
//! and sends the browser to the preview host's [`ENTER_PATH`], where the
//! cookie is set.
//!
//! Forwarding: each upstream connection is `ssh -W 127.0.0.1:<port>` as the
//! person who started the thread, with a key and five-minute certificate of
//! its own and a tunnel ticket that wakes the machine and keeps it up, as the
//! browser terminal does; HTTP/1.1 runs over that stream. Idle connections
//! are kept a short while for the next request. A WebSocket upgrade gets a
//! connection of its own, relayed both ways until either side closes or the
//! person's access ends. The guest never receives Hearth's cookies, nor an
//! `Authorization` header that is a Hearth session.
//!
//! Published apps (docs/plans/permanent-hosting.md) are served here too, with no
//! console and no session: the row and its machine are read on every request, and
//! the app sees the public `Host`. Their names are matched first and exactly.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::auth::{IdentityProvider, SessionKind, check_return_to};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hosting::{self, Visibility};
use crate::hostrpc::HostRpc;
use crate::http::{ApiError, App, LOGIN_STATE_COOKIE, SESSION_COOKIE, principal, session_cookie};
use crate::previews::{self, COOKIE, ENTER_PATH, Preview, Site};
use crate::principal::Principal;
use crate::service::TunnelTicket;
use crate::terminal::{self, ForwardProcess, SessionKey};
use crate::{Error, Result};

/// Upstream connections this process holds at once, across previews.
const MAX_CONNECTIONS: usize = 256;
/// Idle connections kept per preview.
const MAX_IDLE: usize = 8;
/// How long an idle connection is kept. It holds a tunnel ticket, which
/// keeps the machine from stopping for idleness.
const IDLE: Duration = Duration::from_secs(60);
/// Waking the machine, signing, logging in and the HTTP handshake.
const CONNECT_WAIT: Duration = Duration::from_secs(45);
/// From sending a request to its response's headers.
const RESPONSE_WAIT: Duration = Duration::from_secs(120);
/// How often a relayed WebSocket rechecks the person's access.
const RECHECK: Duration = Duration::from_secs(1);

static CONNECTIONS: Semaphore = Semaphore::const_new(MAX_CONNECTIONS);
/// Published apps have their own pool: anyone on the internet can open these, and
/// that must not starve the previews of people signed in.
static PUBLISHED_CONNECTIONS: Semaphore = Semaphore::const_new(MAX_CONNECTIONS);

/// Idle upstream connections by preview.
static IDLE_CONNECTIONS: LazyLock<Mutex<HashMap<Uuid, Vec<Idle>>>> = LazyLock::new(|| {
    // Dropped when stale even if no request comes to take one: each holds
    // a tunnel ticket.
    tokio::spawn(async {
        loop {
            tokio::time::sleep(IDLE / 2).await;
            let mut idle = IDLE_CONNECTIONS.lock().expect("lock poisoned");
            for kept in idle.values_mut() {
                kept.retain(|c| c.fresh());
            }
            idle.retain(|_, kept| !kept.is_empty());
        }
    });
    Mutex::new(HashMap::new())
});

struct Idle {
    sender: SendRequest<Body>,
    since: Instant,
}

impl Idle {
    fn fresh(&self) -> bool {
        !self.sender.is_closed() && self.since.elapsed() < IDLE
    }
}

/// What keeps one upstream connection: its `ssh`, its ticket and its share
/// of [`MAX_CONNECTIONS`]. Shared by the connection's driver and, after an
/// upgrade, its relay; the last one to finish closes it.
struct Keep {
    process: ForwardProcess,
    ticket: TunnelTicket,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

async fn release(keep: Arc<Keep>) {
    if let Some(keep) = Arc::into_inner(keep) {
        keep.process.close().await;
        keep.ticket.close().await;
    }
}

/// Serve a request for a preview host; anything else goes on to the
/// console's routes.
pub async fn dispatch<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    request: Request,
    next: Next,
) -> Response {
    let host = request_host(&request);
    if let Some(name) = app
        .threads
        .hosting_site()
        .zip(host.as_deref())
        .and_then(|(site, host)| site.name_of(host))
    {
        return serve_published(app, name, request).await;
    }
    let Some(site) = app.threads.preview_site() else {
        return next.run(request).await;
    };
    let Some(token) = host.and_then(|host| site.token_of(&host)) else {
        return next.run(request).await;
    };
    let site = site.clone();
    serve(app, &site, token, request).await
}

/// The host a request was sent to: HTTP/1.1's `Host`, or HTTP/2's
/// `:authority`.
fn request_host(request: &Request) -> Option<String> {
    request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .or_else(|| request.uri().authority().map(|a| a.as_str().to_owned()))
}

async fn serve<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    app: Arc<App<R, P>>,
    site: &Site,
    token: String,
    request: Request,
) -> Response {
    if request.uri().path() == ENTER_PATH {
        let (method, uri) = (request.method().clone(), request.uri().clone());
        return enter(&app, &token, &method, &uri).await;
    }
    let value = match preview_cookie(request.headers()) {
        Cookie::One(value) => value,
        Cookie::None => return to_console(&app, &token, request.method(), request.uri()),
        Cookie::Many => {
            return text(
                StatusCode::BAD_REQUEST,
                "This request carries more than one preview cookie.",
            );
        }
    };
    let found = match app.control.pool.get().await {
        Ok(client) => previews::find_session(&client, &token, &value).await,
        Err(err) => Err(err.into()),
    };
    let (preview, session) = match found {
        Ok(Some(found)) => found,
        // An ended preview or console session: the console says which.
        Ok(None) => return to_console(&app, &token, request.method(), request.uri()),
        Err(err) => return failed(&err),
    };
    if let Err(why) = allowed(&app, &preview, session).await {
        return text(StatusCode::FORBIDDEN, why);
    }
    let front = Front::Preview {
        session,
        scheme: site.scheme().to_owned(),
    };
    forward(app, front, preview, request).await
}

/// Serves a published app. Anything that is not a live route is a plain 404, the
/// same for a name never used as for a revoked one.
async fn serve_published<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    app: Arc<App<R, P>>,
    name: String,
    request: Request,
) -> Response {
    let not_found = || text(StatusCode::NOT_FOUND, "There is no app here.");
    let client = match app.control.pool.get().await {
        Ok(client) => client,
        Err(err) => return failed(&err.into()),
    };
    let route = match hosting::by_name(&client, &name).await {
        Ok(Some(route)) if route.live => route,
        Ok(_) => return not_found(),
        Err(err) => return failed(&err),
    };
    let mut held = None;
    if route.visibility == Visibility::Link {
        // A capability in the URL becomes a cookie, and the URL loses it, so it
        // does not stay in history or reach the app in a Referer.
        if let Some(secret) = query_value(request.uri(), hosting::LINK_PARAM) {
            return match hosting::link_is_live(&client, route.id, &secret).await {
                Ok(true) => enter_link(request.uri(), &secret),
                Ok(false) => not_found(),
                Err(err) => failed(&err),
            };
        }
        held = link_cookie(request.headers());
        let live = match &held {
            Some(secret) => hosting::link_is_live(&client, route.id, secret).await,
            None => Ok(false),
        };
        match live {
            Ok(true) => {}
            Ok(false) => return not_found(),
            Err(err) => return failed(&err),
        }
    }
    drop(client);
    let scheme = app
        .threads
        .hosting_site()
        .map_or("https", |site| site.scheme())
        .to_owned();
    let preview = route_as_upstream(&route);
    forward(
        app,
        Front::Published {
            route: route.id,
            scheme,
            link: held,
        },
        preview,
        request,
    )
    .await
}

/// The fields the forwarding reads, for a route. It has no token or expiry to
/// check here: `Front::Published` rechecks the route itself.
fn route_as_upstream(route: &hosting::Route) -> Preview {
    Preview {
        id: route.id,
        token: String::new(),
        team_id: route.team_id,
        machine_id: route.machine_id,
        thread_id: route.thread_id.unwrap_or(route.id),
        call_id: String::new(),
        port: route.port,
        started_by: route.owner_id,
        created_at_unix: route.created_at_unix,
        expires_at_unix: route.expires_at_unix.unwrap_or(i64::MAX),
        revoked_at_unix: route.revoked_at_unix,
        live: route.live,
    }
}

fn query_value(uri: &Uri, name: &str) -> Option<String> {
    url::form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn link_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == hosting::LINK_COOKIE)
        .map(|(_, value)| value.to_owned())
}

/// Sets the capability's cookie, and sends the browser to the same page without it.
fn enter_link(uri: &Uri, secret: &str) -> Response {
    let kept: Vec<(String, String)> = uri
        .query()
        .map(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .filter(|(key, _)| key != hosting::LINK_PARAM)
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    // `//evil.com/` would be another site to a browser.
    let mut location = format!("/{}", uri.path().trim_start_matches(['/', '\\']));
    if !kept.is_empty() {
        location.push('?');
        location.push_str(
            &url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(kept)
                .finish(),
        );
    }
    let mut response = redirect(&location);
    let cookie = format!(
        "{}={secret}; Path=/; Secure; HttpOnly; SameSite=Lax",
        hosting::LINK_COOKIE
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// What a request came in through, which decides what the app sees and what keeps
/// a relayed connection open.
enum Front {
    /// Rechecks the preview, the person's session and their access.
    Preview { session: Uuid, scheme: String },
    /// Rechecks the route. The app sees its public `Host`.
    Published {
        route: Uuid,
        scheme: String,
        /// The capability this connection came in on.
        link: Option<String>,
    },
}

/// `GET /api/internal/tls/ask?domain=`: whether the edge proxy may get a certificate
/// for a name. Only a live route gets one, so Hearth cannot be made to request
/// certificates for arbitrary names. A route's name is public by intention, so
/// answering for it reveals nothing.
pub async fn tls_ask<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    Query(query): Query<TlsAsk>,
) -> StatusCode {
    let Some(name) = app
        .threads
        .hosting_site()
        .and_then(|site| site.name_of(&query.domain))
    else {
        return StatusCode::NOT_FOUND;
    };
    let live = match app.control.pool.get().await {
        Ok(client) => matches!(hosting::by_name(&client, &name).await, Ok(Some(r)) if r.live),
        Err(_) => false,
    };
    if live {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

/// `POST .../routes/{id}/links`: a new capability for a `link` app, shown once. Its
/// owner may, and so may anyone who may log in to the machine. A tool's result is
/// journaled, so `publish_port` cannot hand one out; this answer is never stored.
pub async fn mint_route_link<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, Uuid)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let route = hosting::get(&client, id)
        .await?
        .filter(|r| r.machine_id == record.id && r.live && r.visibility == Visibility::Link)
        .ok_or_else(|| Error::NotFound("no such link app on this machine".into()))?;
    may_mint_link(&app, &who, &team, &machine, &route).await?;
    let site = app
        .threads
        .hosting_site()
        .ok_or_else(|| Error::NotFound("published apps are not served here".into()))?;
    let secret = hosting::mint_link(&client, route.id, who.user_id(), LINK_MINUTES).await?;
    let url = format!("{}?{}={secret}", site.url(&route.name), hosting::LINK_PARAM);
    Ok(Json(json!({ "url": url })).into_response())
}

/// Who may mint a capability for `route`: its owner, and anyone who may log in to the
/// machine. Seeing the machine is not enough. Every path that mints one comes here.
pub(crate) async fn may_mint_link<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    app: &App<R, P>,
    who: &Principal,
    team: &str,
    machine: &str,
    route: &hosting::Route,
) -> Result<()> {
    if who.user_id() != Some(route.owner_id) {
        app.control
            .machine_for(who, team, machine, Action::Ssh)
            .await?;
    }
    Ok(())
}

/// How long a link from [`mint_route_link`] lasts: long enough to share a demo.
const LINK_MINUTES: i32 = 7 * 24 * 60;

#[derive(Deserialize)]
pub struct TlsAsk {
    domain: String,
}

/// `GET /api/v1/teams/{team}/machines/{machine}/routes`: a machine's published apps.
pub async fn routes<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let site = app.threads.hosting_site();
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let live = hosting::live_on(&client, record.id).await?;
    let shown: Vec<_> = live
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "port": r.port,
                "url": site.map(|s| s.url(&r.name)),
                "visibility": r.visibility,
                "thread_id": r.thread_id,
                "owner": r.owner_id,
                "created_at_unix": r.created_at_unix,
                "expires_at_unix": r.expires_at_unix,
            })
        })
        .collect();
    Ok(Json(json!({ "routes": shown })).into_response())
}

/// `DELETE /api/v1/teams/{team}/machines/{machine}/routes/{id}`: unpublish now. Its
/// owner may, and so may anyone who may log in to the machine.
pub async fn revoke_route<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, Uuid)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let route = hosting::get(&client, id)
        .await?
        .filter(|r| r.machine_id == record.id)
        .ok_or_else(|| Error::NotFound("no such app on this machine".into()))?;
    drop(client);
    if who.user_id() != Some(route.owner_id) {
        app.control
            .machine_for(&who, &team, &machine, Action::Ssh)
            .await?;
    }
    match app.threads.revoke_route(&route, &who).await? {
        Some(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        None => Err(Error::NotFound("the app was already unpublished".into()).into()),
    }
}

/// Whether the person behind `session` may still view `preview`'s machine;
/// if not, what to tell them.
async fn allowed<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    preview: &Preview,
    session: Uuid,
) -> std::result::Result<(), &'static str> {
    let who = app
        .auth
        .session_principal(session)
        .await
        .map_err(|_| "Your Hearth session ended: sign in again, then reopen the preview.")?;
    app.control
        .require_on(
            &who,
            Action::ViewMachine,
            preview.team_id,
            preview.machine_id,
        )
        .await
        .map_err(|_| "You may no longer view this machine, so its previews are closed to you.")
}

enum Cookie {
    None,
    One(String),
    Many,
}

/// The preview cookie, refusing two: a page on the guest's server could set
/// a second one of the same name for its own host.
fn preview_cookie(headers: &HeaderMap) -> Cookie {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_owned());
    match (values.next(), values.next()) {
        (None, _) => Cookie::None,
        (Some(value), None) if !value.is_empty() => Cookie::One(value),
        _ => Cookie::Many,
    }
}

/// Send a page load without a usable cookie to the console's way in, which
/// signs the person in if need be and comes back with a code.
fn to_console<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    token: &str,
    method: &Method,
    uri: &Uri,
) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return text(
            StatusCode::UNAUTHORIZED,
            "Open this preview from its link in Hearth first.",
        );
    }
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let location = format!(
        "{}/preview/{token}?path={}",
        app.web.origin,
        url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
    );
    redirect(&location)
}

#[derive(Deserialize)]
pub struct OpenQuery {
    path: Option<String>,
}

/// `GET /preview/{token}` on the console: the way into a preview. A person
/// signed in to the console who may view the machine gets a one-time code
/// for their session and is sent to the preview host with it; anyone else is
/// sent to sign in first.
pub async fn open<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path(token): Path<String>,
    Query(query): Query<OpenQuery>,
) -> Response {
    let Some(site) = app.threads.preview_site() else {
        return text(StatusCode::NOT_FOUND, "This Hearth serves no previews.");
    };
    if !previews::is_token(&token) {
        return text(StatusCode::NOT_FOUND, "No such preview.");
    }
    let path = query
        .path
        .filter(|p| check_return_to(p).is_ok())
        .unwrap_or_else(|| "/".to_owned());
    let signed_in = match session_cookie(&headers) {
        Some(cookie) => app.auth.web_session(&cookie).await.ok(),
        None => None,
    };
    let Some((session, who)) = signed_in else {
        let back = format!(
            "/preview/{token}?path={}",
            url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
        );
        return redirect(&format!(
            "/auth/web/login?return_to={}",
            url::form_urlencoded::byte_serialize(back.as_bytes()).collect::<String>()
        ));
    };
    let client = match app.control.pool.get().await {
        Ok(client) => client,
        Err(err) => return failed(&err.into()),
    };
    let preview = match previews::by_token(&client, &token).await {
        Ok(Some(preview)) if preview.live => preview,
        Ok(_) => return text(StatusCode::GONE, "This preview has ended."),
        Err(err) => return failed(&err),
    };
    if app
        .control
        .require_on(
            &who,
            Action::ViewMachine,
            preview.team_id,
            preview.machine_id,
        )
        .await
        .is_err()
    {
        return text(
            StatusCode::FORBIDDEN,
            "You may not view this machine, so you may not open its previews.",
        );
    }
    let code = match previews::mint_entry(&client, preview.id, session).await {
        Ok(code) => code,
        Err(err) => return failed(&err),
    };
    let enter = format!(
        "{ENTER_PATH}?code={code}&path={}",
        url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
    );
    redirect(&site.url_of(&token, &enter))
}

/// The preview host's [`ENTER_PATH`]: trade a one-time code for the preview
/// cookie, then go to the page the person asked for.
async fn enter<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    token: &str,
    method: &Method,
    uri: &Uri,
) -> Response {
    if *method != Method::GET {
        return text(StatusCode::METHOD_NOT_ALLOWED, "Only GET enters a preview.");
    }
    let mut code = None;
    let mut path = None;
    for (name, value) in url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()) {
        match name.as_ref() {
            "code" => code = Some(value.into_owned()),
            "path" => path = Some(value.into_owned()),
            _ => {}
        }
    }
    let path = path
        .filter(|p| check_return_to(p).is_ok())
        .unwrap_or_else(|| "/".to_owned());
    let refused = || {
        text(
            StatusCode::FORBIDDEN,
            "This entry link was used already or has expired: open the preview again from Hearth.",
        )
    };
    let Some(code) = code else { return refused() };
    let client = match app.control.pool.get().await {
        Ok(client) => client,
        Err(err) => return failed(&err.into()),
    };
    let (preview_id, session) = match previews::redeem_entry(&client, token, &code).await {
        Ok(Some(redeemed)) => redeemed,
        Ok(None) => return refused(),
        Err(err) => return failed(&err),
    };
    let (value, preview) = match async {
        let value = previews::open_session(&client, preview_id, session).await?;
        let preview = previews::get(&client, preview_id)
            .await?
            .ok_or_else(|| Error::NotFound("the preview ended".into()))?;
        Ok::<_, Error>((value, preview))
    }
    .await
    {
        Ok(opened) => opened,
        Err(err) => return failed(&err),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let max_age = (preview.expires_at_unix - now).max(0);
    let mut response = redirect(&path);
    let headers = response.headers_mut();
    if let Ok(cookie) = HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={max_age}"
    )) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// Send `request` to the preview's port and return what the guest answers.
async fn forward<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    app: Arc<App<R, P>>,
    front: Front,
    preview: Preview,
    mut request: Request,
) -> Response {
    let published = matches!(front, Front::Published { .. });
    let upgrade = wants_upgrade(request.headers());
    let downstream = upgrade.then(|| hyper::upgrade::on(&mut request));
    let host = request_host(&request).unwrap_or_default();
    let (mut parts, body) = request.into_parts();
    scrub_request(&app, &mut parts.headers, upgrade).await;
    let headers = &mut parts.headers;
    // A preview looks local to its server; a published app sees its public name.
    let (shown_host, scheme) = match &front {
        Front::Preview { scheme, .. } => (format!("localhost:{}", preview.port), scheme),
        Front::Published { scheme, .. } => (host.clone(), scheme),
    };
    if let Ok(value) = HeaderValue::from_str(&shown_host) {
        headers.insert(header::HOST, value);
    }
    if let Ok(value) = HeaderValue::from_str(&host) {
        headers.insert(HeaderName::from_static("x-forwarded-host"), value);
    }
    if let Ok(value) = HeaderValue::from_str(scheme) {
        headers.insert(HeaderName::from_static("x-forwarded-proto"), value);
    }
    parts.uri = parts
        .uri
        .path_and_query()
        .and_then(|p| Uri::try_from(p.as_str()).ok())
        .unwrap_or_else(|| Uri::from_static("/"));
    parts.version = axum::http::Version::HTTP_11;
    let outgoing = axum::http::Request::from_parts(parts, body);

    let pooled = if upgrade { None } else { checkout(preview.id) };
    let (mut sender, keep) = match pooled {
        Some(sender) => (sender, None),
        None => match tokio::time::timeout(CONNECT_WAIT, connect(&app, &preview)).await {
            Ok(Ok((sender, keep))) => (sender, Some(keep)),
            // A stopped machine or a spent budget, neither of which a visitor can fix
            // by trying at once.
            Ok(Err(Error::Conflict(_))) if published => {
                let mut response = text(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "This app is not available right now.",
                );
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
                return response;
            }
            Ok(Err(err)) => {
                // Anonymous visitors of a published app learn nothing of the host.
                let why = if published {
                    "This app could not reach its machine.".to_owned()
                } else {
                    format!("The preview could not reach its machine: {}", err.message())
                };
                return text(StatusCode::BAD_GATEWAY, &why);
            }
            Err(_) => {
                return text(
                    StatusCode::GATEWAY_TIMEOUT,
                    "The machine did not answer in time: it may still be starting. Reload in a moment.",
                );
            }
        },
    };
    let sent = tokio::time::timeout(RESPONSE_WAIT, sender.send_request(outgoing)).await;
    let mut response = match sent {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => {
            return text(
                StatusCode::BAD_GATEWAY,
                &format!(
                    "Nothing answered on port {} inside the machine: start the server there, then reload.",
                    preview.port
                ),
            );
        }
        Err(_) => {
            return text(
                StatusCode::GATEWAY_TIMEOUT,
                &format!(
                    "The server on port {} did not answer in time.",
                    preview.port
                ),
            );
        }
    };
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        if let (Some(downstream), Some(keep)) = (downstream, keep) {
            let upstream = hyper::upgrade::on(&mut response);
            tokio::spawn(relay(app, preview, front, downstream, upstream, keep));
        }
    } else if !upgrade {
        give_back(preview.id, sender);
    }
    let (mut parts, body) = response.into_parts();
    scrub_response(&mut parts.headers, parts.status);
    if published {
        scrub_published_cookies(&mut parts.headers);
    }
    Response::from_parts(parts, Body::new(body))
}

/// Open an upstream connection for `preview`, as its starter.
async fn connect<R: HostRpc + 'static, P: IdentityProvider>(
    app: &App<R, P>,
    preview: &Preview,
) -> Result<(SendRequest<Body>, Arc<Keep>)> {
    // A route's stand-in has no token.
    let published = preview.token.is_empty();
    let pool = if published {
        &PUBLISHED_CONNECTIONS
    } else {
        &CONNECTIONS
    };
    let permit = pool.try_acquire().map_err(|_| {
        Error::Conflict("too many preview connections are open; try again shortly".into())
    })?;
    // Before anything below can call the host or write a row.
    if published
        && !app
            .threads
            .hosting_site()
            .is_some_and(|site| site.may_connect(preview.id))
    {
        return Err(Error::Conflict(
            "this app has opened too many connections; try again shortly".into(),
        ));
    }
    let starter = app.auth.user_principal(preview.started_by).await?;
    let (team, machine) = names(app, preview).await?;
    let (ticket, note) = if published {
        (
            app.control
                .open_app_tunnel(&starter, &team, &machine)
                .await?,
            format!("published={}", preview.id),
        )
    } else {
        (
            app.control.open_tunnel(&starter, &team, &machine).await?,
            format!("preview={}", preview.id),
        )
    };
    let key = SessionKey::generate().await?;
    let issued = app
        .control
        .issue_noted_certificate(&starter, &team, &machine, &key.public_key, &note)
        .await?;
    let target = app.threads.login_target(
        ticket.guest_addr,
        &issued.login,
        issued.host_key.as_deref().unwrap_or_default(),
    );
    let forward = terminal::forward(&target, key, &issued.certificate, preview.port)?;
    let keep = Arc::new(Keep {
        process: forward.process,
        ticket,
        _permit: permit,
    });
    let (sender, connection) = match http1::handshake(TokioIo::new(forward.stream)).await {
        Ok(handshake) => handshake,
        Err(err) => {
            release(keep).await;
            return Err(Error::Host(format!("the preview connection failed: {err}")));
        }
    };
    let held = keep.clone();
    tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
        release(held).await;
    });
    Ok((sender, keep))
}

/// The team slug and machine name of `preview`'s machine.
async fn names<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    preview: &Preview,
) -> Result<(String, String)> {
    let client = app.control.pool.get().await?;
    let row = client
        .query_opt(
            "SELECT t.slug, m.name FROM machines m JOIN teams t ON t.id = m.team_id
              WHERE m.id = $1 AND t.id = $2",
            &[&preview.machine_id, &preview.team_id],
        )
        .await?
        .ok_or_else(|| Error::NotFound("the preview's machine was deleted".into()))?;
    Ok((row.get(0), row.get(1)))
}

/// A kept connection for `preview` that can take a request now.
fn checkout(preview: Uuid) -> Option<SendRequest<Body>> {
    let mut idle = IDLE_CONNECTIONS.lock().expect("lock poisoned");
    let kept = idle.get_mut(&preview)?;
    kept.retain(|c| c.fresh());
    let ready = kept.iter().rposition(|c| c.sender.is_ready())?;
    Some(kept.swap_remove(ready).sender)
}

/// Keep a connection for the next request; the oldest goes past
/// [`MAX_IDLE`]. One still answering is taken only once it is ready.
fn give_back(preview: Uuid, sender: SendRequest<Body>) {
    if sender.is_closed() {
        return;
    }
    let mut idle = IDLE_CONNECTIONS.lock().expect("lock poisoned");
    let kept = idle.entry(preview).or_default();
    kept.push(Idle {
        sender,
        since: Instant::now(),
    });
    if kept.len() > MAX_IDLE {
        kept.remove(0);
    }
}

/// Relay an upgraded connection (a WebSocket) both ways until either side
/// closes or the person may no longer view the machine.
async fn relay<R: HostRpc, P: IdentityProvider>(
    app: Arc<App<R, P>>,
    preview: Preview,
    front: Front,
    downstream: hyper::upgrade::OnUpgrade,
    upstream: hyper::upgrade::OnUpgrade,
    keep: Arc<Keep>,
) {
    let upgraded = tokio::time::timeout(Duration::from_secs(10), async {
        Ok::<_, hyper::Error>((downstream.await?, upstream.await?))
    })
    .await;
    if let Ok(Ok((downstream, upstream))) = upgraded {
        let mut downstream = TokioIo::new(downstream);
        let mut upstream = TokioIo::new(upstream);
        let authority = async {
            loop {
                tokio::time::sleep(RECHECK).await;
                let live = match (&front, app.control.pool.get().await) {
                    (Front::Preview { session, .. }, Ok(client)) => {
                        let live = matches!(
                            previews::get(&client, preview.id).await,
                            Ok(Some(p)) if p.live
                        );
                        drop(client);
                        live && allowed(&app, &preview, *session).await.is_ok()
                    }
                    (Front::Published { route, link, .. }, Ok(client)) => {
                        let route_live = matches!(
                            hosting::get(&client, *route).await,
                            Ok(Some(r)) if r.live
                        );
                        let link_live = match link {
                            Some(secret) => matches!(
                                hosting::link_is_live(&client, *route, secret).await,
                                Ok(true)
                            ),
                            None => true,
                        };
                        drop(client);
                        // The forwarding logs in as its owner, who must still have access.
                        let owner_allowed = match app.auth.user_principal(preview.started_by).await
                        {
                            Ok(owner) => app
                                .control
                                .require_on(
                                    &owner,
                                    Action::ViewMachine,
                                    preview.team_id,
                                    preview.machine_id,
                                )
                                .await
                                .is_ok(),
                            Err(_) => false,
                        };
                        route_live && link_live && owner_allowed
                    }
                    (_, Err(_)) => false,
                };
                if !live {
                    break;
                }
            }
        };
        tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream) => {}
            _ = authority => {}
        }
    }
    release(keep).await;
}

/// Whether a request asks to switch protocols (a WebSocket).
fn wants_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
}

/// Headers that describe one hop, never forwarded (RFC 9110 7.6.1).
const HOP_BY_HOP: [&str; 7] = [
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
];

/// Remove the hop's own headers, including those `Connection` names.
fn strip_hop_by_hop(headers: &mut HeaderMap, keep_upgrade: bool) {
    let named: Vec<String> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty() && !(keep_upgrade && t == "upgrade"))
        .collect();
    for name in named {
        headers.remove(name.as_str());
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    if keep_upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    } else {
        headers.remove(header::CONNECTION);
        headers.remove(header::UPGRADE);
    }
}

/// What the guest must not receive: Hearth's own cookies, an
/// `Authorization` that is a Hearth session, and headers a client could use
/// to pose as the proxy.
async fn scrub_request<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    headers: &mut HeaderMap,
    upgrade: bool,
) {
    strip_hop_by_hop(headers, upgrade);
    let kept: Vec<String> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(name, _)| name);
            name != COOKIE
                && name != hosting::LINK_COOKIE
                && name != SESSION_COOKIE
                && name != LOGIN_STATE_COOKIE
        })
        .map(str::to_owned)
        .collect();
    headers.remove(header::COOKIE);
    if !kept.is_empty()
        && let Ok(value) = HeaderValue::from_str(&kept.join("; "))
    {
        headers.insert(header::COOKIE, value);
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_owned());
    if let Some(token) = bearer
        && (app
            .auth
            .authenticate(&token, SessionKind::Cli)
            .await
            .is_ok()
            || app
                .auth
                .authenticate(&token, SessionKind::Web)
                .await
                .is_ok())
    {
        headers.remove(header::AUTHORIZATION);
    }
    for name in [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
    ] {
        headers.remove(name);
    }
}

/// The guest's response, less its hop's headers and any attempt to set the
/// preview cookie.
fn scrub_response(headers: &mut HeaderMap, status: StatusCode) {
    strip_hop_by_hop(headers, status == StatusCode::SWITCHING_PROTOCOLS);
    let kept: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|v| {
            let name = v
                .to_str()
                .ok()
                .and_then(|v| v.split(';').next())
                .and_then(|pair| pair.split_once('='))
                .map(|(name, _)| name.trim());
            name != Some(COOKIE) && name != Some(hosting::LINK_COOKIE)
        })
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for value in kept {
        headers.append(header::SET_COOKIE, value);
    }
}

/// A published app's cookies stay on its own host: `Domain` goes, so one team's app
/// cannot set cookies on another's, and Hearth's own names are dropped.
fn scrub_published_cookies(headers: &mut HeaderMap) {
    let kept: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| {
            let text = value.to_str().ok()?;
            let mut parts = text.split(';');
            let pair = parts.next()?.trim();
            let name = pair.split_once('=').map_or(pair, |(name, _)| name).trim();
            if name == SESSION_COOKIE
                || name == LOGIN_STATE_COOKIE
                || name.starts_with("__Host-hearth")
            {
                return None;
            }
            let attributes: Vec<&str> = parts
                .map(str::trim)
                .filter(|a| !a.to_ascii_lowercase().starts_with("domain"))
                .collect();
            let mut out = pair.to_owned();
            for attribute in attributes {
                out.push_str("; ");
                out.push_str(attribute);
            }
            HeaderValue::from_str(&out).ok()
        })
        .collect();
    headers.remove(header::SET_COOKIE);
    for value in kept {
        headers.append(header::SET_COOKIE, value);
    }
}

fn redirect(location: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A plain-text answer of the preview host's own; never HTML built from
/// request data.
fn text(status: StatusCode, message: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        message.to_owned(),
    )
        .into_response()
}

fn failed(err: &Error) -> Response {
    eprintln!("hearth-control: preview: {err}");
    text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The preview failed; try again shortly.",
    )
}

// ---- the console's records -------------------------------------------------

/// `GET /api/v1/teams/{team}/machines/{machine}/previews`: a machine's live
/// previews, for anyone who may view it.
pub async fn list<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine)): Path<(String, String)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let site = app.threads.preview_site();
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let live = previews::live_on(&client, record.id).await?;
    let shown: Vec<_> = live
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "port": p.port,
                "url": site.map(|s| s.url(&p.token)),
                "thread_id": p.thread_id,
                "started_by": p.started_by,
                "created_at_unix": p.created_at_unix,
                "expires_at_unix": p.expires_at_unix,
            })
        })
        .collect();
    Ok(Json(json!({ "previews": shown })).into_response())
}

/// `DELETE /api/v1/teams/{team}/machines/{machine}/previews/{id}`: end a
/// preview now. Its starter may, and so may anyone who may log in to the
/// machine (they could stop its server anyway).
pub async fn revoke<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    State(app): State<Arc<App<R, P>>>,
    headers: HeaderMap,
    Path((team, machine, id)): Path<(String, String, Uuid)>,
) -> std::result::Result<Response, ApiError> {
    let who = principal(&app, &headers).await?;
    let (record, _, _) = app
        .control
        .machine_for(&who, &team, &machine, Action::ViewMachine)
        .await?;
    let client = app.control.pool.get().await.map_err(Error::from)?;
    let preview = previews::get(&client, id)
        .await?
        .filter(|p| p.machine_id == record.id)
        .ok_or_else(|| Error::NotFound("no such preview on this machine".into()))?;
    drop(client);
    if who.user_id() != Some(preview.started_by) {
        app.control
            .machine_for(&who, &team, &machine, Action::Ssh)
            .await?;
    }
    match app.threads.revoke_preview(&preview, &who).await? {
        Some(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        None => Err(Error::NotFound("the preview had already ended".into()).into()),
    }
}
