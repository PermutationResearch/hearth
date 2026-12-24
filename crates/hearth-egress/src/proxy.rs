//! The proxy itself: one request at a time, decided, logged, and relayed.
//!
//! Two shapes are accepted, and nothing else:
//!
//! - `CONNECT host:443` — a TLS tunnel, opaque in both directions. The log has
//!   the host, the port and byte counts, never the URL inside TLS.
//! - An absolute-URI plain HTTP request (`GET http://host/path`) — forwarded
//!   with `Connection: close`, so the path is in the log and the exchange has
//!   one clear end.
//!
//! Every attempt writes exactly one line, including refusals, because a
//! refused connection is the thing a person most needs to see. The line is
//! written from whatever the exchange learned, so an I/O error after the
//! decision still names the host rather than erasing it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::allowlist::SharedAllowlist;
use crate::guard::{Denied, Guard, Resolve, Target};
use crate::ledger::{Entry, Ledger, now_stamp};
use crate::limits::Limits;
use crate::{IO_TIMEOUT, MAX_HEAD};

/// The port a `CONNECT` tunnel may name.
const CONNECT_PORT: u16 = 443;
/// The port an absolute-URI request may name.
const PLAIN_PORT: u16 = 80;
/// How long a tunnel may move no bytes before it is ended. A stalled peer
/// otherwise pins a permit, a task and a descriptor until the unit restarts.
const IDLE: Duration = Duration::from_secs(300);
/// Pre-header connections allowed per listener, before the tunnel limit
/// applies. Four per tunnel leaves room for a client's parallel fetches
/// without letting idle sockets exhaust the process.
const CONNECTIONS_PER_TUNNEL: usize = 4;
/// The pause after a transient `accept` failure, so the loop does not spin.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);
/// `EMFILE`, `ENFILE` and `ENOBUFS` on Linux and macOS.
const TRANSIENT_ACCEPT: [i32; 3] = [24, 23, 105];
/// The longest host name a log line keeps. A request head may carry 8 KiB.
const MAX_LOGGED_HOST: usize = 255;
/// One relay chunk. Large enough to keep syscalls rare, small enough that the
/// byte budget is charged as it moves.
const CHUNK: usize = 16 * 1024;

/// One parsed request line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// `CONNECT host:port HTTP/1.1`
    Connect { host: String, port: u16 },
    /// `GET http://host/path HTTP/1.1` — the port is 80 unless written.
    Plain {
        method: String,
        host: String,
        port: u16,
    },
}

/// Why a request line could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    /// Not `METHOD TARGET HTTP/1.x`, or a target the proxy cannot parse.
    RequestLine,
    /// A URL scheme other than `http` in absolute form.
    Scheme,
    /// A userinfo part, which this proxy never forwards.
    Userinfo,
}

/// Parses the first line of a request head.
///
/// # Errors
/// Returns [`Malformed`] for anything but a `CONNECT` with a port and an
/// absolute `http://` URL.
pub fn parse_request_line(line: &str) -> Result<Request, Malformed> {
    let mut parts = line.split(' ').filter(|part| !part.is_empty());
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Malformed::RequestLine);
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Malformed::RequestLine);
    }
    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, None).ok_or(Malformed::RequestLine)?;
        return Ok(Request::Connect { host, port });
    }
    let rest = target.strip_prefix("http://").ok_or_else(|| {
        if target.contains("://") {
            Malformed::Scheme
        } else {
            Malformed::RequestLine
        }
    })?;
    let (authority, _path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return Err(Malformed::Userinfo);
    }
    let (host, port) =
        split_host_port(authority, Some(PLAIN_PORT)).ok_or(Malformed::RequestLine)?;
    Ok(Request::Plain {
        method: method.to_owned(),
        host,
        port,
    })
}

/// Splits `host:port`, `[v6]:port` or `host` (defaulting to `default`).
fn split_host_port(authority: &str, default: Option<u16>) -> Option<(String, u16)> {
    if authority.is_empty() || !authority.is_ascii() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        let port = match after.strip_prefix(':') {
            Some(port) => port.parse().ok()?,
            None if after.is_empty() => default?,
            None => return None,
        };
        return Some((format!("[{host}]"), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host.to_owned(), port.parse().ok()?)),
        Some(_) => None,
        None => Some((authority.to_owned(), default?)),
    }
}

/// Rewrites a client head for the origin: `Connection: close`, no proxy
/// headers, so the exchange ends with the response, and `Host` set to `host`,
/// the name the allowlist checked. RFC 9112 section 3.2.2 has a proxy replace
/// whatever `Host` the client sent, which could otherwise name a site on the
/// same address that the allowlist never saw.
fn origin_head(head: &str, host: &str) -> String {
    let mut out = String::with_capacity(head.len() + host.len() + 32);
    let mut lines = head.split("\r\n").filter(|line| !line.is_empty());
    if let Some(request_line) = lines.next() {
        out.push_str(request_line);
        out.push_str("\r\nHost: ");
        out.push_str(host);
        out.push_str("\r\n");
    }
    // A line that starts with whitespace continues the header above it, so it
    // goes with that header. The first has only the `Host` above to continue.
    let mut dropping = true;
    for line in lines {
        if !line.starts_with([' ', '\t']) {
            let name = line
                .split(':')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            dropping = matches!(name.as_str(), "proxy-connection" | "connection" | "host");
        }
        if dropping {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out
}

/// A header block and whatever followed it in the same read.
struct Head {
    text: String,
    rest: Vec<u8>,
}

/// Reads a header block, bounded by [`MAX_HEAD`], keeping any bytes after it.
///
/// The timeout covers the whole block, not each read, so a peer that drips one
/// byte every nine seconds cannot hold a connection for hours.
async fn read_head(stream: &mut TcpStream) -> io::Result<Head> {
    let deadline = tokio::time::Instant::now() + IO_TIMEOUT;
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];
    loop {
        let read = tokio::time::timeout_at(deadline, stream.read(&mut chunk))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "header read timed out"))??;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before the header ended",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = find_head_end(&buffer) {
            let rest = buffer.split_off(end);
            let text = String::from_utf8(buffer)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "header is not UTF-8"))?;
            if bare_control(&text) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "header line has a bare CR or LF",
                ));
            }
            return Ok(Head { text, rest });
        }
        if buffer.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header is larger than the proxy accepts",
            ));
        }
    }
}

/// Whether a head contains a CR not followed by LF, or an LF not preceded by
/// CR. Origin servers that accept bare LF would read such a line as a new
/// header, which would bypass the `Connection` rewrite.
fn bare_control(head: &str) -> bool {
    let bytes = head.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'\r' if bytes.get(index + 1) != Some(&b'\n') => return true,
            b'\n' if index == 0 || bytes[index - 1] != b'\r' => return true,
            _ => {}
        }
    }
    false
}

/// Finds the end of a header block, returning the index just past the blank
/// line.
fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

/// Copies one direction until EOF, then half-closes the far side so the peer
/// learns the request is complete.
///
/// Every chunk is charged to the machine's window as it moves, so a rate is a
/// rate rather than an admission threshold, and a spent window ends the tunnel.
/// A read that moves nothing for [`IDLE`] ends it too.
async fn pump<R, W>(from: &mut R, to: &mut W, moved: &AtomicU64, limits: &Limits) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; CHUNK];
    loop {
        let read = match tokio::time::timeout(IDLE, from.read(&mut buffer)).await {
            Ok(Ok(0)) => {
                to.shutdown().await?;
                return Ok(());
            }
            Ok(Ok(read)) => read,
            Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
            Ok(Err(err)) => return Err(err),
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "tunnel moved no bytes",
                ));
            }
        };
        limits.charge(read as u64);
        moved.fetch_add(read as u64, Ordering::Relaxed);
        if limits.bytes_spent() {
            return Err(io::Error::other("egress budget for the minute is spent"));
        }
        if let Err(err) = to.write_all(&buffer[..read]).await {
            // Half-close so the other direction can finish reading.
            let _ = to.shutdown().await;
            return Err(err);
        }
    }
}

/// Sends a plain request's head to the origin and reads the origin's head back.
///
/// Returns what was sent and what came back, both with any body bytes that
/// arrived alongside. Both are charged to the machine's window: header bytes
/// cross the uplink like any other, and a stream of tiny requests would
/// otherwise move bytes the budget never sees.
async fn exchange_heads(
    origin: &mut TcpStream,
    request: &Head,
    host: &str,
    limits: &Limits,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut forwarded = origin_head(&request.text, host).into_bytes();
    forwarded.extend_from_slice(&request.rest);
    limits.charge(forwarded.len() as u64);
    origin.write_all(&forwarded).await?;
    let response = read_head(origin).await?;
    let mut answered = response.text.into_bytes();
    answered.extend_from_slice(&response.rest);
    limits.charge(answered.len() as u64);
    Ok((forwarded, answered))
}

/// Relays both directions until each ends, counting bytes as they move.
///
/// The counts are returned even when a direction fails, so a log row never
/// loses a transfer that really happened. `stop` ends the relay when it
/// resolves, which closes both sides.
async fn relay(
    client: &mut TcpStream,
    origin: TcpStream,
    limits: &Limits,
    stop: impl Future<Output = ()>,
) -> (u64, u64, io::Result<()>) {
    let (mut client_read, mut client_write) = client.split();
    let (mut origin_read, mut origin_write) = origin.into_split();
    let up = AtomicU64::new(0);
    let down = AtomicU64::new(0);
    let result = {
        let up = &up;
        let down = &down;
        let request = pump(&mut client_read, &mut origin_write, up, limits);
        let response = pump(&mut origin_read, &mut client_write, down, limits);
        tokio::select! {
            (request, response) = async { tokio::join!(request, response) } => request.and(response),
            () = stop => Err(io::Error::other("the relay was told to stop")),
        }
    };
    (
        up.load(Ordering::Relaxed),
        down.load(Ordering::Relaxed),
        result,
    )
}

/// Writes a refusal and closes.
async fn refuse(stream: &mut TcpStream, status: u16, body: &str) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status} {}\r\ncontent-type: text/plain; charset=utf-8\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}\n",
        reason(status),
        body.len() + 1
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn reason(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        403 => "Forbidden",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// What one connection produced, and the row it becomes.
#[derive(Debug, Default)]
struct Outcome {
    method: String,
    host: String,
    port: u16,
    status: u16,
    up: u64,
    down: u64,
    denied: Option<Denied>,
}

impl Outcome {
    /// The row for a connection that ended before a request line was read.
    fn invalid(method: String, host: String, status: u16, denied: Option<Denied>) -> Self {
        Self {
            method,
            host,
            status,
            denied,
            ..Self::default()
        }
    }
}

/// One host's proxy: the decision, the budget, and the log.
#[derive(Debug)]
pub struct Proxy<R> {
    allowlist: SharedAllowlist,
    guard: Guard<R>,
    ledger: Ledger,
    limits: Arc<Limits>,
    connections: Arc<Semaphore>,
    /// The path the refusal text names, so it matches the unit's file.
    config_path: String,
    /// Where tests connect once the guard has said yes: the guard refuses
    /// every address a test can listen on.
    #[cfg(test)]
    origin_for_tests: Option<std::net::SocketAddr>,
}

impl<R: Resolve + 'static> Proxy<R> {
    /// Wires the pieces for one listener.
    pub fn new(
        allowlist: impl Into<SharedAllowlist>,
        resolver: R,
        ledger: Ledger,
        limits: impl Into<Arc<Limits>>,
        config_path: impl Into<String>,
    ) -> Self {
        let limits = limits.into();
        let connections = Arc::new(Semaphore::new(
            (limits.max_tunnels() * CONNECTIONS_PER_TUNNEL).max(8),
        ));
        Self {
            allowlist: allowlist.into(),
            guard: Guard::new(resolver),
            ledger,
            limits,
            connections,
            config_path: config_path.into(),
            #[cfg(test)]
            origin_for_tests: None,
        }
    }

    /// Accepts connections for one machine's slot until the listener fails.
    ///
    /// A transient `accept` failure (a descriptor or buffer shortage) pauses and
    /// continues, because exiting here would remove egress from every machine
    /// on the host. Only an error that cannot pass on its own ends the loop.
    ///
    /// # Errors
    /// Returns an I/O error from `accept` that is not transient.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, slot: u16) -> io::Result<()> {
        loop {
            let (mut stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(err) if transient(&err) => {
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
                Err(err) => return Err(err),
            };
            if !peer_matches_slot(peer.ip(), slot) {
                eprintln!("hearth-egress: rejected peer {peer} for slot {slot}");
                continue;
            }
            let Ok(permit) = self.connections.clone().try_acquire_owned() else {
                // Too many connections in flight to even read this one's head.
                self.reject_busy(&mut stream, slot).await;
                continue;
            };
            let proxy = Arc::clone(&self);
            tokio::spawn(async move {
                proxy.serve_one(stream, slot).await;
                drop(permit);
            });
        }
    }

    /// Answers one connection and writes exactly one log line.
    pub async fn serve_one(&self, mut stream: TcpStream, slot: u16) {
        // Without it, a small write waits until the guest acknowledges the one
        // before it: about 40 ms on Linux, for each streamed answer.
        stream.set_nodelay(true).ok();
        let started = Instant::now();
        let mut outcome = Outcome::default();
        let _ = self.exchange(&mut stream, &mut outcome).await;
        self.record(slot, &outcome, started.elapsed()).await;
    }

    /// Refuses a connection without reading it, and logs that it happened.
    async fn reject_busy(&self, stream: &mut TcpStream, slot: u16) {
        let _ = refuse(stream, 503, &Denied::Busy.explanation("(server)")).await;
        let outcome = Outcome {
            method: "?".to_owned(),
            host: "(busy)".to_owned(),
            status: 503,
            denied: Some(Denied::Busy),
            ..Outcome::default()
        };
        self.record(slot, &outcome, Duration::ZERO).await;
    }

    async fn record(&self, slot: u16, outcome: &Outcome, elapsed: Duration) {
        let host = truncate(&outcome.host, MAX_LOGGED_HOST);
        let entry = Entry {
            at: now_stamp(),
            slot,
            method: &outcome.method,
            host: &host,
            port: outcome.port,
            status: outcome.status,
            up: outcome.up,
            down: outcome.down,
            ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            denied: outcome.denied.map(Denied::as_str),
        };
        if let Err(err) = self.ledger.append(&entry).await {
            eprintln!("hearth-egress: cannot write the request log: {err}");
        }
    }

    /// Fills `out` as it learns, so an error after the decision keeps the
    /// request's identity in the log.
    async fn exchange(&self, stream: &mut TcpStream, out: &mut Outcome) -> io::Result<()> {
        let head = match read_head(stream).await {
            Ok(head) => head,
            Err(err) => {
                let body = format!("hearth-egress: {err}");
                let _ = refuse(stream, 400, &body).await;
                *out = Outcome::invalid(
                    "?".to_owned(),
                    "invalid".to_owned(),
                    400,
                    Some(Denied::Malformed),
                );
                return Ok(());
            }
        };
        let line = head.text.lines().next().unwrap_or_default();
        let request = match parse_request_line(line) {
            Ok(request) => request,
            Err(_) => {
                let _ = refuse(stream, 400, "hearth-egress: unsupported request").await;
                *out = Outcome::invalid(
                    "-".to_owned(),
                    "invalid".to_owned(),
                    400,
                    Some(Denied::Malformed),
                );
                return Ok(());
            }
        };
        let (method, host, port, plain) = match request {
            Request::Connect { host, port } => ("CONNECT".to_owned(), host, port, false),
            Request::Plain { method, host, port } => (method, host, port, true),
        };
        out.method = method;
        out.host = host;
        out.port = port;

        let allowed_port = if plain { PLAIN_PORT } else { CONNECT_PORT };
        if port != allowed_port {
            let denied = Denied::Port;
            let _ = refuse(stream, denied.status(), &denied.explanation(&out.host)).await;
            out.status = denied.status();
            out.denied = Some(denied);
            return Ok(());
        }

        if self.limits.bytes_spent() {
            let denied = Denied::Bytes;
            let _ = refuse(stream, denied.status(), &denied.explanation(&out.host)).await;
            out.status = denied.status();
            out.denied = Some(denied);
            return Ok(());
        }

        // Held until the exchange ends. Taken before the lookup, so a request
        // waiting on DNS counts against the machine's tunnels too.
        let Some(_tunnel) = self.limits.try_tunnel() else {
            let denied = Denied::Tunnels;
            let _ = refuse(stream, denied.status(), &denied.explanation(&out.host)).await;
            out.status = denied.status();
            out.denied = Some(denied);
            return Ok(());
        };

        let allowlist = self.allowlist.current();
        let address = match self.guard.target(&out.host, port, &allowlist).await {
            Target::Address(address) => address,
            Target::Refused(denied) => {
                let body = format!(
                    "{} (config: {})",
                    denied.explanation(&out.host),
                    self.config_path
                );
                let _ = refuse(stream, denied.status(), &body).await;
                out.status = denied.status();
                out.denied = Some(denied);
                return Ok(());
            }
        };

        #[cfg(test)]
        let address = self.origin_for_tests.unwrap_or(address);
        let Ok(Ok(origin)) = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(address)).await
        else {
            let body = format!("hearth-egress: cannot connect to {}:{}", out.host, out.port);
            let _ = refuse(stream, 502, &body).await;
            out.status = 502;
            return Ok(());
        };
        origin.set_nodelay(true).ok();

        if !plain {
            // Bytes the client sent after its header belong to the tunnel.
            let mut origin = origin;
            if !head.rest.is_empty() {
                self.limits.charge(head.rest.len() as u64);
                origin.write_all(&head.rest).await?;
            }
            stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            out.status = 200;
            let (up, down, result) = self.relay_while_allowed(stream, origin, out).await;
            out.up = up.saturating_add(head.rest.len() as u64);
            out.down = down;
            return result;
        }

        let mut origin = origin;
        let (forwarded, answered) =
            exchange_heads(&mut origin, &head, &out.host, &self.limits).await?;
        out.status = String::from_utf8_lossy(&answered)
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        out.down = answered.len() as u64;
        stream.write_all(&answered).await?;
        let (up, down, result) = self.relay_while_allowed(stream, origin, out).await;
        out.up = (forwarded.len() as u64).saturating_add(up);
        out.down = out.down.saturating_add(down);
        result
    }
}

impl<R: Resolve + 'static> Proxy<R> {
    /// [`relay`], ended if this request's name leaves the allowlist. The row
    /// keeps what moved and says why it stopped.
    async fn relay_while_allowed(
        &self,
        stream: &mut TcpStream,
        origin: TcpStream,
        out: &mut Outcome,
    ) -> (u64, u64, io::Result<()>) {
        let revoked = AtomicBool::new(false);
        let watch_name = async {
            self.allowlist.revoked(&out.host).await;
            revoked.store(true, Ordering::Relaxed);
        };
        let relayed = relay(stream, origin, &self.limits, watch_name).await;
        if revoked.load(Ordering::Relaxed) {
            out.denied = Some(Denied::Revoked);
        }
        relayed
    }
}

/// Whether an `accept` failure is a resource shortage the loop can ride out.
fn transient(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::OutOfMemory
    ) || err
        .raw_os_error()
        .is_some_and(|code| TRANSIENT_ACCEPT.contains(&code))
}

/// Cuts a string to at most `max` characters, keeping the log bounded.
fn truncate(value: &str, max: usize) -> String {
    match value.char_indices().nth(max) {
        Some((index, _)) => value[..index].to_owned(),
        None => value.to_owned(),
    }
}

/// Whether `peer` is the guest address of `slot`: the host side is `.1` of the
/// machine's `/30`, the guest `.2`.
pub(crate) fn peer_matches_slot(peer: std::net::IpAddr, slot: u16) -> bool {
    if !(1..=16_383).contains(&slot) {
        return false;
    }
    let guest = u32::from_be_bytes([172, 30, 0, 0]) + u32::from(slot) * 4 + 2;
    peer == std::net::IpAddr::V4(std::net::Ipv4Addr::from(guest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowlist::Allowlist;

    #[test]
    fn only_the_slots_guest_address_is_accepted() {
        for (slot, peer, expected) in [
            (1, "172.30.0.6", true),
            (1, "172.30.0.10", false),
            (1, "172.30.0.5", false),
            (16383, "172.30.255.254", true),
            (0, "172.30.0.2", false),
            (16384, "172.30.0.2", false),
            (1, "::1", false),
        ] {
            assert_eq!(
                peer_matches_slot(peer.parse().unwrap(), slot),
                expected,
                "slot {slot}, peer {peer}"
            );
        }
    }

    use std::net::{IpAddr, SocketAddr};

    use crate::guard::ResolveFuture;

    struct Fixed(Vec<IpAddr>);

    impl Resolve for Fixed {
        fn resolve(&self, _host: &str, _port: u16) -> ResolveFuture<'_> {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    struct WaitingResolver(Arc<Semaphore>);

    impl Resolve for WaitingResolver {
        fn resolve(&self, _host: &str, _port: u16) -> ResolveFuture<'_> {
            self.0.add_permits(1);
            Box::pin(std::future::pending())
        }
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn concurrent_requests_above_tunnel_limit_are_refused() {
        let dir =
            std::env::temp_dir().join(format!("hearth-egress-tunnel-cap-{}", std::process::id()));
        let ledger = Ledger::open(&dir).expect("ledger");
        let resolving = Arc::new(Semaphore::new(0));
        let proxy = Arc::new(Proxy::new(
            Allowlist::parse(&["example.test"]).expect("allowlist"),
            WaitingResolver(Arc::clone(&resolving)),
            ledger.clone(),
            Limits::new(1, 1024),
            "/etc/hearth/egress.toml",
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let first_proxy = Arc::clone(&proxy);
        let mut first = TcpStream::connect(address).await.expect("first client");
        let (stream, _) = listener.accept().await.expect("first accept");
        let first_task = tokio::spawn(async move { first_proxy.serve_one(stream, 1).await });
        first
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
            .await
            .expect("first request");
        tokio::time::timeout(Duration::from_secs(2), resolving.acquire())
            .await
            .expect("first lookup began")
            .expect("semaphore")
            .forget();

        let mut second = TcpStream::connect(address).await.expect("second client");
        let (stream, _) = listener.accept().await.expect("second accept");
        let second_task = tokio::spawn(async move { proxy.serve_one(stream, 1).await });
        second
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
            .await
            .expect("second request");
        let mut response = String::new();
        let read =
            tokio::time::timeout(Duration::from_secs(2), second.read_to_string(&mut response))
                .await;
        first_task.abort();
        let _ = first_task.await;
        // Not aborted: it still writes its log line after the answer, and the
        // directory cannot be removed under that write.
        let logged = tokio::time::timeout(Duration::from_secs(2), second_task).await;
        std::fs::remove_dir_all(&dir).expect("cleanup");
        read.expect("second request must be refused promptly")
            .expect("read response");
        logged
            .expect("the refusal is logged promptly")
            .expect("second task");
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    }

    #[test]
    fn connect_names_a_port_and_a_host() {
        assert_eq!(
            parse_request_line("CONNECT example.test:443 HTTP/1.1"),
            Ok(Request::Connect {
                host: "example.test".to_owned(),
                port: 443
            })
        );
        assert_eq!(
            parse_request_line("CONNECT [2606:4700::1]:443 HTTP/1.1"),
            Ok(Request::Connect {
                host: "[2606:4700::1]".to_owned(),
                port: 443
            })
        );
    }

    #[test]
    fn plain_requests_keep_their_method_and_default_port() {
        assert_eq!(
            parse_request_line("GET http://example.test/path HTTP/1.1"),
            Ok(Request::Plain {
                method: "GET".to_owned(),
                host: "example.test".to_owned(),
                port: 80,
            })
        );
        assert_eq!(
            parse_request_line("POST http://example.test:80/ HTTP/1.1"),
            Ok(Request::Plain {
                method: "POST".to_owned(),
                host: "example.test".to_owned(),
                port: 80,
            })
        );
    }

    #[test]
    fn an_at_sign_in_the_path_is_not_userinfo() {
        assert_eq!(
            parse_request_line("GET http://example.test/a@b HTTP/1.1"),
            Ok(Request::Plain {
                method: "GET".to_owned(),
                host: "example.test".to_owned(),
                port: 80,
            })
        );
        assert!(matches!(
            parse_request_line("GET http://user@example.test/ HTTP/1.1"),
            Err(Malformed::Userinfo)
        ));
    }

    #[test]
    fn nonsense_is_malformed() {
        for line in [
            "",
            "GET /path HTTP/1.1",
            "GET https://example.test/ HTTP/1.1",
            "GET http://user:pass@example.test/ HTTP/1.1",
            "CONNECT example.test HTTP/1.1",
            "CONNECT example.test:443 HTTP/2.0",
            "CONNECT example.test:443",
        ] {
            assert!(parse_request_line(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn an_origin_head_drops_proxy_headers_and_closes() {
        let head = "GET http://example.test/ HTTP/1.1\r\nHost: example.test\r\n\
                    Proxy-Connection: keep-alive\r\nConnection: keep-alive\r\n\r\n";
        let rewritten = origin_head(head, "example.test");
        assert!(rewritten.contains("Host: example.test"));
        assert!(!rewritten.to_ascii_lowercase().contains("proxy-connection"));
        assert_eq!(
            rewritten
                .to_ascii_lowercase()
                .matches("connection: close")
                .count(),
            1,
            "{rewritten}"
        );
        assert!(rewritten.ends_with("\r\n\r\n"));
    }

    #[test]
    fn an_origin_head_names_only_the_host_the_request_line_named() {
        let head = "GET http://example.test/ HTTP/1.1\r\nHost: evil.example\r\n\
                    Accept: */*\r\nhost : evil.example\r\nHOST: evil.example\r\n\r\n";
        let rewritten = origin_head(head, "example.test");
        assert!(!rewritten.contains("evil.example"), "{rewritten}");
        assert!(rewritten.contains("Host: example.test\r\n"), "{rewritten}");
        assert!(rewritten.contains("Accept: */*\r\n"), "{rewritten}");
    }

    #[test]
    fn a_folded_line_cannot_extend_the_host() {
        for head in [
            "GET http://example.test/ HTTP/1.1\r\n evil.example\r\n\r\n",
            "GET http://example.test/ HTTP/1.1\r\nHost: a\r\n\tevil.example\r\n\r\n",
            "GET http://example.test/ HTTP/1.1\r\nConnection: a\r\n evil.example\r\n\r\n",
        ] {
            let rewritten = origin_head(head, "example.test");
            assert!(!rewritten.contains("evil.example"), "{rewritten}");
        }
        let kept = origin_head(
            "GET http://example.test/ HTTP/1.1\r\nX-Note: a\r\n b\r\n\r\n",
            "example.test",
        );
        assert!(kept.contains("X-Note: a\r\n b\r\n"), "{kept}");
    }

    #[test]
    fn a_bare_line_feed_is_refused() {
        assert!(bare_control(
            "GET / HTTP/1.1\r\nX: y\nConnection: close\r\n\r\n"
        ));
        assert!(bare_control("GET / HTTP/1.1\rX: y\r\n\r\n"));
        assert!(!bare_control("GET / HTTP/1.1\r\nX: y\r\n\r\n"));
    }

    #[test]
    fn the_head_end_is_found_past_the_blank_line() {
        assert_eq!(find_head_end(b"GET / HTTP/1.1\r\n\r\nbody"), Some(18));
        assert_eq!(find_head_end(b"GET / HTTP/1.1\r\n"), None);
    }

    #[test]
    fn a_host_is_cut_for_the_log() {
        let long = "a".repeat(MAX_LOGGED_HOST + 10);
        let cut = truncate(&long, MAX_LOGGED_HOST);
        assert_eq!(cut.len(), MAX_LOGGED_HOST);
        assert_eq!(truncate("crates.io", MAX_LOGGED_HOST), "crates.io");
    }

    #[test]
    fn a_resource_shortage_does_not_end_the_loop() {
        assert!(transient(&io::Error::from_raw_os_error(24)));
        assert!(transient(&io::Error::from(
            io::ErrorKind::ConnectionAborted
        )));
        assert!(!transient(&io::Error::from(io::ErrorKind::InvalidInput)));
    }

    /// Two loopback pairs, so `relay`'s two directions can be observed
    /// separately. The guard never sees this traffic.
    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn plain_request_heads_are_charged_to_the_budget() {
        const ANSWER: &[u8] = b"HTTP/1.1 204 No Content\r\n\r\n";
        let origin_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let origin_addr = origin_listener.local_addr().expect("addr");
        let answer = tokio::spawn(async move {
            let (mut peer, _) = origin_listener.accept().await.expect("origin peer");
            let mut buffer = [0_u8; 512];
            let _ = peer.read(&mut buffer).await.expect("request head");
            peer.write_all(ANSWER).await.expect("response head");
            peer
        });
        let request = Head {
            text: "GET http://example.test/ HTTP/1.1\r\nHost: example.test\r\n\r\n".to_owned(),
            rest: Vec::new(),
        };
        // A budget of exactly the bytes both heads carry.
        let heads = (origin_head(&request.text, "example.test").len() + ANSWER.len()) as u64;
        let limits = Limits::new(4, heads);
        let mut origin = TcpStream::connect(origin_addr).await.expect("origin");
        let (forwarded, answered) = exchange_heads(&mut origin, &request, "example.test", &limits)
            .await
            .expect("heads");
        let _peer = answer.await.expect("origin task");
        assert_eq!((forwarded.len() + answered.len()) as u64, heads);
        assert!(
            limits.bytes_spent(),
            "the head bytes must count against the minute"
        );
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn the_relay_carries_bytes_both_ways() {
        let guest_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let guest_addr = guest_listener.local_addr().expect("addr");
        let origin_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let origin_addr = origin_listener.local_addr().expect("addr");

        let client = TcpStream::connect(guest_addr).await.expect("client");
        let origin = TcpStream::connect(origin_addr).await.expect("origin");
        let (mut guest_peer, _) = guest_listener.accept().await.expect("guest peer");
        let (mut origin_peer, _) = origin_listener.accept().await.expect("origin peer");

        let limits = Limits::new(4, 1024 * 1024);
        let relayed = tokio::spawn(async move {
            let mut client = client;
            relay(&mut client, origin, &limits, std::future::pending()).await
        });
        guest_peer.write_all(b"hello").await.expect("write");
        let mut buffer = [0_u8; 5];
        origin_peer.read_exact(&mut buffer).await.expect("read");
        assert_eq!(&buffer, b"hello");
        origin_peer.write_all(b"world").await.expect("write");
        guest_peer.read_exact(&mut buffer).await.expect("read");
        assert_eq!(&buffer, b"world");
        drop(guest_peer);
        drop(origin_peer);
        let (up, down, result) = relayed.await.expect("relay");
        assert!(result.is_ok(), "{result:?}");
        assert_eq!((up, down), (5, 5), "counts survive the tunnel");
    }

    /// A proxy for `example.test` whose guard passes and whose connection
    /// goes to a loopback origin; the origin echoes until told otherwise.
    async fn tunnelling_proxy(
        dir: &std::path::Path,
        allowlist: SharedAllowlist,
    ) -> (Proxy<Fixed>, tokio::task::JoinHandle<()>) {
        let origin = TcpListener::bind("127.0.0.1:0").await.expect("origin");
        let address = origin.local_addr().expect("origin address");
        let echo = tokio::spawn(async move {
            let (mut peer, _) = origin.accept().await.expect("origin peer");
            let (mut read, mut write) = peer.split();
            let _ = tokio::io::copy(&mut read, &mut write).await;
        });
        let mut proxy = Proxy::new(
            allowlist,
            Fixed(vec![IpAddr::from([93, 184, 216, 34])]),
            Ledger::open(dir).expect("ledger"),
            Limits::new(4, 1024 * 1024),
            "/etc/hearth/egress.toml",
        );
        proxy.origin_for_tests = Some(address);
        (proxy, echo)
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn removing_a_name_closes_its_open_tunnel_and_logs_why() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-revoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let allowlist = SharedAllowlist::from(Allowlist::parse(&["example.test"]).expect("list"));
        let (proxy, echo) = tunnelling_proxy(&dir, allowlist.clone()).await;
        let ledger = proxy.ledger.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let served = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            proxy.serve_one(stream, 3).await;
        });

        let mut client = TcpStream::connect(address).await.expect("connect");
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
            .await
            .expect("request");
        let mut established = vec![0_u8; b"HTTP/1.1 200 Connection Established\r\n\r\n".len()];
        client.read_exact(&mut established).await.expect("200");
        client.write_all(b"ping").await.expect("ping");
        let mut pong = [0_u8; 4];
        client
            .read_exact(&mut pong)
            .await
            .expect("the tunnel carries bytes");
        assert_eq!(&pong, b"ping");

        allowlist.set(Allowlist::parse(&["other.test"]).expect("list"));
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut rest))
            .await
            .expect("the tunnel closes when its name leaves the list")
            .ok();
        tokio::time::timeout(Duration::from_secs(2), served)
            .await
            .expect("the request ends")
            .expect("task");
        echo.abort();

        let stamp = now_stamp();
        let text = std::fs::read_to_string(ledger.path_for(&stamp[..10])).expect("log");
        std::fs::remove_dir_all(&dir).ok();
        let row: serde_json::Value = serde_json::from_str(text.trim()).expect("one line");
        assert_eq!(row["denied"], "revoked");
        assert_eq!(row["status"], 200, "it was allowed when it opened");
        assert_eq!(
            (row["up"].as_u64(), row["down"].as_u64()),
            (Some(4), Some(4)),
            "{row}"
        );
    }

    /// An origin that answers in two small writes, as a streaming API does.
    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_reply_in_two_small_writes_is_not_held_back() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-nagle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let allowlist = SharedAllowlist::from(Allowlist::parse(&["example.test"]).expect("list"));
        let (mut proxy, echo) = tunnelling_proxy(&dir, allowlist).await;
        echo.abort();
        let origin = TcpListener::bind("127.0.0.1:0").await.expect("origin");
        proxy.origin_for_tests = Some(origin.local_addr().expect("origin address"));
        let answering = tokio::spawn(async move {
            let (mut peer, _) = origin.accept().await.expect("origin peer");
            peer.set_nodelay(true).expect("nodelay");
            let mut ask = [0_u8; 1];
            while peer.read_exact(&mut ask).await.is_ok() {
                peer.write_all(b"head").await.expect("first write");
                tokio::time::sleep(Duration::from_millis(1)).await;
                peer.write_all(b"tail").await.expect("second write");
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let served = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            proxy.serve_one(stream, 3).await;
        });

        let mut client = TcpStream::connect(address).await.expect("connect");
        client.set_nodelay(true).expect("nodelay");
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
            .await
            .expect("request");
        let mut established = vec![0_u8; b"HTTP/1.1 200 Connection Established\r\n\r\n".len()];
        client.read_exact(&mut established).await.expect("200");
        let mut took = Vec::new();
        for _ in 0..21 {
            let asked = Instant::now();
            client.write_all(b"?").await.expect("ask");
            let mut reply = [0_u8; 8];
            client.read_exact(&mut reply).await.expect("reply");
            assert_eq!(&reply, b"headtail");
            took.push(asked.elapsed());
        }
        drop(client);
        served.await.expect("task");
        answering.await.expect("origin");
        std::fs::remove_dir_all(&dir).ok();
        took.sort();
        assert!(
            took[10] < Duration::from_millis(20),
            "the second write waited for an acknowledgement: median {:?}",
            took[10]
        );
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_name_added_while_running_is_allowed_at_its_next_request() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-added-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let allowlist = SharedAllowlist::from(Allowlist::default());
        let (proxy, echo) = tunnelling_proxy(&dir, allowlist.clone()).await;
        let proxy = Arc::new(proxy);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let served = {
            let proxy = Arc::clone(&proxy);
            tokio::spawn(async move {
                for _ in 0..2 {
                    let (stream, _) = listener.accept().await.expect("accept");
                    proxy.serve_one(stream, 3).await;
                }
            })
        };
        let ask = || async {
            let mut client = TcpStream::connect(address).await.expect("connect");
            client
                .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
                .await
                .expect("request");
            let mut first = [0_u8; 12];
            client.read_exact(&mut first).await.expect("status line");
            String::from_utf8_lossy(&first).into_owned()
        };
        assert_eq!(ask().await, "HTTP/1.1 403");
        allowlist.set(Allowlist::parse(&["example.test"]).expect("list"));
        assert_eq!(ask().await, "HTTP/1.1 200");
        echo.abort();
        served.abort();
        let _ = served.await;
        std::fs::remove_dir_all(&dir).ok();
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_private_target_is_refused_and_logged_once() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-proxy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ledger = Ledger::open(&dir).expect("ledger");
        let allowlist = Allowlist::parse(&["example.test"]).expect("allowlist");
        let proxy = Proxy::new(
            allowlist,
            Fixed(vec![IpAddr::from([10, 0, 0, 1])]),
            ledger.clone(),
            Limits::new(4, 1024),
            "/etc/hearth/egress.toml",
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address: SocketAddr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            proxy.serve_one(stream, 3).await;
        });
        let mut client = TcpStream::connect(address).await.expect("connect");
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test\r\n\r\n")
            .await
            .expect("write");
        let mut response = String::new();
        client.read_to_string(&mut response).await.expect("read");
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        assert!(response.contains("will not connect to"), "{response}");
        task.await.expect("task");

        let stamp = now_stamp();
        let text = std::fs::read_to_string(ledger.path_for(&stamp[..10])).expect("log");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1, "{text}");
        let row: serde_json::Value = serde_json::from_str(lines[0]).expect("json");
        assert_eq!(row["denied"], "private_range");
        assert_eq!(row["slot"], 3);
        assert_eq!(row["status"], 403);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_connect_to_another_port_is_refused_and_logged() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ledger = Ledger::open(&dir).expect("ledger");
        let proxy = Proxy::new(
            Allowlist::parse(&["example.test"]).expect("allowlist"),
            Fixed(vec![IpAddr::from([93, 184, 216, 34])]),
            ledger.clone(),
            Limits::new(4, 1024),
            "/etc/hearth/egress.toml",
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            proxy.serve_one(stream, 2).await;
        });
        let mut client = TcpStream::connect(address).await.expect("connect");
        client
            .write_all(b"CONNECT example.test:22 HTTP/1.1\r\n\r\n")
            .await
            .expect("write");
        let mut response = String::new();
        client.read_to_string(&mut response).await.expect("read");
        task.await.expect("task");
        let stamp = now_stamp();
        let text = std::fs::read_to_string(ledger.path_for(&stamp[..10])).expect("log");
        std::fs::remove_dir_all(&dir).ok();
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        let row: serde_json::Value = serde_json::from_str(text.trim()).expect("one json line");
        assert_eq!(row["denied"], "port");
        assert_eq!(row["port"], 22);
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn listener_drops_a_connection_from_another_address() {
        let dir = std::env::temp_dir().join(format!("hearth-egress-peer-{}", std::process::id()));
        let ledger = Ledger::open(&dir).expect("ledger");
        let proxy = Arc::new(Proxy::new(
            Allowlist::parse(&["example.test"]).expect("allowlist"),
            Fixed(vec![IpAddr::from([10, 0, 0, 1])]),
            ledger,
            Limits::new(4, 1024),
            "/etc/hearth/egress.toml",
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let task = tokio::spawn(proxy.serve(listener, 1));
        let mut client = TcpStream::connect(address).await.expect("connect");
        let mut response = [0; 1];
        let closed = tokio::time::timeout(Duration::from_secs(2), client.read(&mut response))
            .await
            .expect("foreign peer should be disconnected");
        assert!(
            matches!(closed, Ok(0)) || closed.is_err(),
            "foreign peer was served: {closed:?}"
        );
        task.abort();
        let _ = task.await;
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn the_proxy_is_send() {
        const fn assert_send<T: Send>() {}
        assert_send::<Proxy<Fixed>>();
    }
}
