//! The per-machine DNS forwarder (E-8).
//!
//! `apt`, `nix` and most runtimes resolve names themselves before they ever
//! talk to the proxy, so a machine needs a resolver. Each machine gets one on
//! its host-side address, over UDP and TCP: a UDP-only stub loses every answer
//! that sets `TC` and expects the client to retry over TCP.
//!
//! The forwarder applies the proxy's allowlist to the question's name: a name
//! the proxy would refuse is answered `REFUSED`, logged, and never leaves the
//! host, so a guest cannot carry data out in the names it looks up. A message
//! with more than one question is refused as malformed, because the packet is
//! forwarded unchanged and only one name is checked. Answers are not read: a
//! `CNAME` may point anywhere, and the proxy's pin decides what is reached.
//! Only the header and the question are read, for the check, the log, the
//! limit and to match an answer to its query; that is the whole parser, so no
//! DNS library runs inside this root process.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

use crate::allowlist::SharedAllowlist;
use crate::ledger::{DnsEntry, Ledger, now_stamp};
use crate::limits::{Limits, Query};
use crate::proxy::peer_matches_slot;

/// The largest DNS message either transport carries.
const MAX_MESSAGE: usize = 65_535;
/// How long upstream has to answer one query.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a TCP client may stay connected without sending a query.
const TCP_IDLE: Duration = Duration::from_secs(10);
/// UDP queries waiting on upstream at once, per machine. Beyond this a query
/// is dropped and the client's own retry covers it.
const UDP_IN_FLIGHT: usize = 64;
/// TCP connections open at once, per machine.
const TCP_CONNECTIONS: usize = 16;
/// The pause after a receive or accept error, so the loop does not spin.
const ERROR_BACKOFF: Duration = Duration::from_millis(50);
/// The longest name a log line keeps, escapes included.
const MAX_LOGGED_NAME: usize = 255 * 4;

/// The header bits this forwarder reads or sets.
const QR: u16 = 0x8000;
const OPCODE: u16 = 0x7800;
const TC: u16 = 0x0200;
const RD: u16 = 0x0100;
const RA: u16 = 0x0080;
const RCODE: u16 = 0x000f;

/// Response codes the forwarder logs or answers with.
pub const FORMERR: u8 = 1;
pub const SERVFAIL: u8 = 2;
pub const REFUSED: u8 = 5;

/// The question of a standard query, as far as the forwarder needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The query's id, which the answer must carry.
    pub id: u16,
    /// The name, lower-cased, labels joined by `.`; bytes outside printable
    /// ASCII, `.` and `\` inside a label are written `\DDD`. The root is `.`.
    pub name: String,
    /// Where the question ends, so a refusal can echo it.
    pub end: usize,
}

/// Reads a standard query's header and its one question.
///
/// `None` for anything else: a response, another opcode, a count other than
/// one question and no answer or authority records, a compression pointer (a
/// query has nothing to point back to), a label over 63 bytes, a name over
/// 255, or a message cut short.
#[must_use]
pub fn parse_query(message: &[u8]) -> Option<Question> {
    let header = message.get(..12)?;
    let id = u16::from_be_bytes([header[0], header[1]]);
    let flags = u16::from_be_bytes([header[2], header[3]]);
    if flags & QR != 0 || flags & OPCODE != 0 || header[4..10] != [0, 1, 0, 0, 0, 0] {
        return None;
    }
    let mut at = 12;
    let mut labels: Vec<String> = Vec::new();
    let mut wire_length = 1;
    loop {
        let length = usize::from(*message.get(at)?);
        at += 1;
        if length == 0 {
            break;
        }
        if length > 63 {
            // Either a compression pointer (0xc0) or a reserved label type.
            return None;
        }
        wire_length += length + 1;
        if wire_length > 255 {
            return None;
        }
        let label = message.get(at..at + length)?;
        at += length;
        labels.push(label.iter().map(|&byte| escape(byte)).collect());
    }
    // QTYPE and QCLASS.
    message.get(at..at + 4)?;
    let name = if labels.is_empty() {
        ".".to_owned()
    } else {
        labels.join(".")
    };
    Some(Question {
        id,
        name,
        end: at + 4,
    })
}

fn escape(byte: u8) -> String {
    match byte {
        b'.' | b'\\' => format!("\\{byte:03}"),
        0x21..=0x7e => char::from(byte.to_ascii_lowercase()).to_string(),
        _ => format!("\\{byte:03}"),
    }
}

/// What a response says, when it answers query `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// The response code.
    pub code: u8,
    /// Whether the answer was cut to fit and the client should ask over TCP.
    pub truncated: bool,
}

/// Reads a response's header. `None` when it is not a response to `id`.
#[must_use]
pub fn parse_answer(message: &[u8], id: u16) -> Option<Answer> {
    let header = message.get(..12)?;
    let flags = u16::from_be_bytes([header[2], header[3]]);
    if u16::from_be_bytes([header[0], header[1]]) != id || flags & QR == 0 {
        return None;
    }
    Some(Answer {
        code: u8::try_from(flags & RCODE).unwrap_or(SERVFAIL),
        truncated: flags & TC != 0,
    })
}

/// A response the forwarder writes itself: the query's header and question,
/// with `code` and no records.
#[must_use]
pub fn reply(query: &[u8], question: &Question, code: u8) -> Vec<u8> {
    let mut message = query[..question.end].to_vec();
    let asked = u16::from_be_bytes([message[2], message[3]]);
    let flags = QR | (asked & RD) | RA | u16::from(code);
    message[2..4].copy_from_slice(&flags.to_be_bytes());
    // One question, no answer, authority or additional records.
    message[4..12].copy_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    message
}

/// The transport a query arrived on, and the one it is forwarded over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Udp,
    Tcp,
}

impl Transport {
    fn as_str(self) -> &'static str {
        match self {
            Transport::Udp => "udp",
            Transport::Tcp => "tcp",
        }
    }
}

/// What to send back for one query, and the log row it becomes.
#[derive(Debug)]
struct Decision {
    /// `None` when nothing is sent: a malformed message, or a refusal of one.
    reply: Option<Vec<u8>>,
    name: String,
    status: u8,
    denied: Option<&'static str>,
    /// Whether to write the row. Only a flood's later refusals are quiet.
    logged: bool,
}

/// One machine's resolver: forwards listed names to the host's upstream,
/// counts against the machine's limits, writes one line per query.
#[derive(Debug)]
pub struct Forwarder {
    upstream: SocketAddr,
    allowlist: SharedAllowlist,
    ledger: Ledger,
    limits: Arc<Limits>,
    udp_in_flight: Arc<Semaphore>,
    tcp_connections: Arc<Semaphore>,
}

impl Forwarder {
    /// Wires the pieces for one machine. `allowlist` and `limits` are the same
    /// values its proxy holds, so a name approved or removed applies to both.
    pub fn new(
        upstream: SocketAddr,
        allowlist: impl Into<SharedAllowlist>,
        ledger: Ledger,
        limits: impl Into<Arc<Limits>>,
    ) -> Self {
        Self {
            upstream,
            allowlist: allowlist.into(),
            ledger,
            limits: limits.into(),
            udp_in_flight: Arc::new(Semaphore::new(UDP_IN_FLIGHT)),
            tcp_connections: Arc::new(Semaphore::new(TCP_CONNECTIONS)),
        }
    }

    /// Answers UDP queries from the slot's guest until the task is dropped.
    ///
    /// # Errors
    /// None in practice: receive errors (an ICMP refusal reported on the
    /// socket, a shortage) pause and continue. The type matches the other
    /// listeners so the binary can join them alike.
    pub async fn serve_udp(self: Arc<Self>, socket: UdpSocket, slot: u16) -> io::Result<()> {
        self.serve_udp_from(socket, slot, peer_matches_slot).await
    }

    async fn serve_udp_from(
        self: Arc<Self>,
        socket: UdpSocket,
        slot: u16,
        accept: fn(IpAddr, u16) -> bool,
    ) -> io::Result<()> {
        let socket = Arc::new(socket);
        let mut buffer = vec![0_u8; MAX_MESSAGE];
        loop {
            let (length, peer) = match socket.recv_from(&mut buffer).await {
                Ok(received) => received,
                Err(_) => {
                    tokio::time::sleep(ERROR_BACKOFF).await;
                    continue;
                }
            };
            if !accept(peer.ip(), slot) {
                continue;
            }
            let Ok(permit) = self.udp_in_flight.clone().try_acquire_owned() else {
                continue;
            };
            let query = buffer[..length].to_vec();
            let forwarder = Arc::clone(&self);
            let socket = Arc::clone(&socket);
            tokio::spawn(async move {
                let started = Instant::now();
                let decision = forwarder.decide(&query, Transport::Udp).await;
                if let Some(answer) = &decision.reply {
                    let _ = socket.send_to(answer, peer).await;
                }
                forwarder
                    .record(slot, Transport::Udp, &decision, started.elapsed())
                    .await;
                drop(permit);
            });
        }
    }

    /// Answers TCP queries from the slot's guest until the listener fails.
    ///
    /// # Errors
    /// None in practice; accept errors pause and continue, as for UDP.
    pub async fn serve_tcp(self: Arc<Self>, listener: TcpListener, slot: u16) -> io::Result<()> {
        self.serve_tcp_from(listener, slot, peer_matches_slot).await
    }

    async fn serve_tcp_from(
        self: Arc<Self>,
        listener: TcpListener,
        slot: u16,
        accept: fn(IpAddr, u16) -> bool,
    ) -> io::Result<()> {
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => {
                    tokio::time::sleep(ERROR_BACKOFF).await;
                    continue;
                }
            };
            if !accept(peer.ip(), slot) {
                continue;
            }
            let Ok(permit) = self.tcp_connections.clone().try_acquire_owned() else {
                continue;
            };
            let forwarder = Arc::clone(&self);
            tokio::spawn(async move {
                forwarder.serve_connection(stream, slot).await;
                drop(permit);
            });
        }
    }

    /// Queries on one TCP connection, in order, each with a two-byte length.
    async fn serve_connection(&self, mut stream: TcpStream, slot: u16) {
        loop {
            let mut length = [0_u8; 2];
            if !matches!(
                tokio::time::timeout(TCP_IDLE, stream.read_exact(&mut length)).await,
                Ok(Ok(_))
            ) {
                return;
            }
            let mut query = vec![0_u8; usize::from(u16::from_be_bytes(length))];
            if !matches!(
                tokio::time::timeout(crate::IO_TIMEOUT, stream.read_exact(&mut query)).await,
                Ok(Ok(_))
            ) {
                return;
            }
            let started = Instant::now();
            let decision = self.decide(&query, Transport::Tcp).await;
            let sent = match &decision.reply {
                Some(answer) => write_framed(&mut stream, answer).await.is_ok(),
                None => false,
            };
            self.record(slot, Transport::Tcp, &decision, started.elapsed())
                .await;
            if !sent {
                return;
            }
        }
    }

    async fn decide(&self, query: &[u8], transport: Transport) -> Decision {
        let question = parse_query(query);
        let name = question
            .as_ref()
            .map_or_else(|| "invalid".to_owned(), |question| question.name.clone());
        if let Query::Refused { first } = self.limits.query() {
            return Decision {
                reply: question.as_ref().map(|q| reply(query, q, REFUSED)),
                name,
                status: REFUSED,
                denied: Some("dns_rate"),
                logged: first,
            };
        }
        let Some(question) = question else {
            return Decision {
                reply: None,
                name,
                status: FORMERR,
                denied: Some("malformed"),
                logged: true,
            };
        };
        if !self.allowlist.current().permits(&question.name) {
            return Decision {
                reply: Some(reply(query, &question, REFUSED)),
                name,
                status: REFUSED,
                denied: Some("allowlist"),
                logged: true,
            };
        }
        let answered = match transport {
            Transport::Udp => exchange_udp(self.upstream, query, question.id).await,
            Transport::Tcp => exchange_tcp(self.upstream, query, question.id).await,
        };
        match answered {
            Ok((answer, parsed)) => Decision {
                reply: Some(answer),
                name,
                status: parsed.code,
                denied: None,
                logged: true,
            },
            Err(_) => Decision {
                reply: Some(reply(query, &question, SERVFAIL)),
                name,
                status: SERVFAIL,
                denied: Some("upstream"),
                logged: true,
            },
        }
    }

    async fn record(
        &self,
        slot: u16,
        transport: Transport,
        decision: &Decision,
        elapsed: Duration,
    ) {
        if !decision.logged {
            return;
        }
        let name = truncate(&decision.name, MAX_LOGGED_NAME);
        let entry = DnsEntry {
            at: now_stamp(),
            kind: "dns",
            slot,
            transport: transport.as_str(),
            name: &name,
            status: decision.status,
            ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            denied: decision.denied,
        };
        if let Err(err) = self.ledger.append_dns(&entry).await {
            eprintln!("hearth-egress: cannot write the request log: {err}");
        }
    }
}

/// Sends `query` to `upstream` over UDP and waits for the answer to `id`.
async fn exchange_udp(
    upstream: SocketAddr,
    query: &[u8],
    id: u16,
) -> io::Result<(Vec<u8>, Answer)> {
    let local: SocketAddr = match upstream {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(local).await?;
    socket.connect(upstream).await?;
    socket.send(query).await?;
    let mut buffer = vec![0_u8; MAX_MESSAGE];
    tokio::time::timeout(UPSTREAM_TIMEOUT, async {
        loop {
            let length = socket.recv(&mut buffer).await?;
            // A stray datagram is skipped, not taken as the answer.
            if let Some(answer) = parse_answer(&buffer[..length], id) {
                return Ok((buffer[..length].to_vec(), answer));
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "upstream did not answer"))?
}

/// Sends `query` to `upstream` over TCP and reads the answer to `id`.
async fn exchange_tcp(
    upstream: SocketAddr,
    query: &[u8],
    id: u16,
) -> io::Result<(Vec<u8>, Answer)> {
    tokio::time::timeout(UPSTREAM_TIMEOUT, async {
        let mut stream = TcpStream::connect(upstream).await?;
        write_framed(&mut stream, query).await?;
        let mut length = [0_u8; 2];
        stream.read_exact(&mut length).await?;
        let mut answer = vec![0_u8; usize::from(u16::from_be_bytes(length))];
        stream.read_exact(&mut answer).await?;
        let parsed = parse_answer(&answer, id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "not the answer asked for")
        })?;
        Ok((answer, parsed))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "upstream did not answer"))?
}

/// Writes one DNS message with its two-byte length.
async fn write_framed(stream: &mut TcpStream, message: &[u8]) -> io::Result<()> {
    let length = u16::try_from(message.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "message too long for TCP"))?;
    let mut framed = Vec::with_capacity(message.len() + 2);
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(message);
    stream.write_all(&framed).await
}

fn truncate(value: &str, max: usize) -> String {
    match value.char_indices().nth(max) {
        Some((index, _)) => value[..index].to_owned(),
        None => value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowlist::Allowlist;
    use proptest::prelude::*;

    /// A standard query for `name` (labels split on `.`), type A, class IN.
    fn query(id: u16, name: &str) -> Vec<u8> {
        let mut message = Vec::new();
        message.extend_from_slice(&id.to_be_bytes());
        message.extend_from_slice(&RD.to_be_bytes());
        message.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.').filter(|label| !label.is_empty()) {
            message.push(u8::try_from(label.len()).expect("short label"));
            message.extend_from_slice(label.as_bytes());
        }
        message.push(0);
        message.extend_from_slice(&[0, 1, 0, 1]);
        message
    }

    /// An answer to `query` with `code`, `truncated` and `answers` A records
    /// pointing back at the question name.
    fn answer(query: &[u8], code: u8, truncated: bool, answers: u16) -> Vec<u8> {
        let question = parse_query(query).expect("query");
        let mut message = reply(query, &question, code);
        if truncated {
            message[2] |= 0x02;
        }
        message[6..8].copy_from_slice(&answers.to_be_bytes());
        for _ in 0..answers {
            message.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
        }
        message
    }

    #[test]
    fn a_query_yields_its_id_and_lower_cased_name() {
        let question = parse_query(&query(0x1234, "Registry.NPMjs.org")).expect("query");
        assert_eq!(question.id, 0x1234);
        assert_eq!(question.name, "registry.npmjs.org");
        assert_eq!(parse_query(&query(1, "")).expect("root").name, ".");
    }

    #[test]
    fn odd_bytes_in_a_label_are_escaped() {
        let mut message = query(1, "ab");
        message[13] = b'.';
        message[14] = 0x07;
        assert_eq!(parse_query(&message).expect("query").name, "\\046\\007");
    }

    #[test]
    fn what_is_not_a_standard_query_is_refused() {
        let good = query(7, "example.com");
        let mut response = good.clone();
        response[2] |= 0x80;
        assert_eq!(parse_query(&response), None, "a response");
        let mut update = good.clone();
        update[2] |= 0x28;
        assert_eq!(parse_query(&update), None, "another opcode");
        let mut empty = good.clone();
        empty[5] = 0;
        assert_eq!(parse_query(&empty), None, "no question");
        let mut two = good.clone();
        two[5] = 2;
        assert_eq!(parse_query(&two), None, "a second question");
        let mut answered = good.clone();
        answered[7] = 1;
        assert_eq!(parse_query(&answered), None, "an answer record");
        let mut authority = good.clone();
        authority[9] = 1;
        assert_eq!(parse_query(&authority), None, "an authority record");
        let mut pointer = good.clone();
        pointer[12] = 0xc0;
        assert_eq!(parse_query(&pointer), None, "a compression pointer");
        assert_eq!(parse_query(&good[..good.len() - 1]), None, "cut short");
        assert_eq!(parse_query(&good[..11]), None, "no header");
        let long = format!("{}.com", "a".repeat(64));
        assert_eq!(parse_query(&query(1, &long)), None, "a 64-byte label");
        let wide = vec!["a".repeat(63); 4].join(".");
        assert_eq!(parse_query(&query(1, &wide)), None, "a 256-byte name");
    }

    #[test]
    fn a_refusal_echoes_the_question_and_carries_its_code() {
        let asked = query(42, "example.com");
        let question = parse_query(&asked).expect("query");
        let refused = reply(&asked, &question, REFUSED);
        assert_eq!(
            parse_answer(&refused, 42),
            Some(Answer {
                code: REFUSED,
                truncated: false
            })
        );
        assert_eq!(refused[12..], asked[12..question.end]);
        assert_eq!(parse_answer(&refused, 43), None, "another id");
    }

    proptest! {
        #[test]
        fn any_bytes_parse_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = parse_query(&bytes);
            let _ = parse_answer(&bytes, 0);
        }

        #[test]
        fn a_query_built_from_labels_parses_back(
            labels in proptest::collection::vec("[a-z0-9-]{1,20}", 1..6),
            id in any::<u16>(),
        ) {
            let name = labels.join(".");
            let question = parse_query(&query(id, &name)).expect("query");
            prop_assert_eq!(question.id, id);
            prop_assert_eq!(question.name, name);
        }
    }

    /// An upstream on loopback that answers UDP with `udp_reply` and TCP with
    /// `tcp_reply`, and counts the UDP queries it saw.
    struct Upstream {
        address: SocketAddr,
        udp_queries: Arc<std::sync::atomic::AtomicUsize>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl Upstream {
        async fn start(udp_reply: fn(&[u8]) -> Vec<u8>, tcp_reply: fn(&[u8]) -> Vec<u8>) -> Self {
            let (udp, tcp, address) = Self::one_port().await;
            let udp_queries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = Arc::clone(&udp_queries);
            let udp_task = tokio::spawn(async move {
                let mut buffer = vec![0_u8; MAX_MESSAGE];
                while let Ok((length, peer)) = udp.recv_from(&mut buffer).await {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = udp.send_to(&udp_reply(&buffer[..length]), peer).await;
                }
            });
            let tcp_task = tokio::spawn(async move {
                while let Ok((mut stream, _)) = tcp.accept().await {
                    let mut length = [0_u8; 2];
                    if stream.read_exact(&mut length).await.is_err() {
                        continue;
                    }
                    let mut asked = vec![0_u8; usize::from(u16::from_be_bytes(length))];
                    if stream.read_exact(&mut asked).await.is_err() {
                        continue;
                    }
                    let _ = write_framed(&mut stream, &tcp_reply(&asked)).await;
                }
            });
            Self {
                address,
                udp_queries,
                tasks: vec![udp_task, tcp_task],
            }
        }

        /// One port number for both transports. A number that is free for UDP
        /// may be taken for TCP, so a taken one is given back and another drawn.
        async fn one_port() -> (UdpSocket, TcpListener, SocketAddr) {
            for _ in 0..50 {
                let udp = UdpSocket::bind("127.0.0.1:0").await.expect("upstream udp");
                let address = udp.local_addr().expect("address");
                match TcpListener::bind(address).await {
                    Ok(tcp) => return (udp, tcp, address),
                    Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
                    Err(e) => panic!("upstream tcp: {e}"),
                }
            }
            panic!("no port was free for both UDP and TCP in 50 draws");
        }
    }

    impl Drop for Upstream {
        fn drop(&mut self) {
            for task in &self.tasks {
                task.abort();
            }
        }
    }

    /// A forwarder for slot 7 on loopback that accepts any peer, with its UDP
    /// and TCP addresses.
    async fn forwarder(
        upstream: SocketAddr,
        ledger: Ledger,
        limits: Limits,
    ) -> (
        SocketAddr,
        SocketAddr,
        Vec<tokio::task::JoinHandle<io::Result<()>>>,
    ) {
        let allowlist = Allowlist::parse(&["crates.io", "registry.npmjs.org", "example.com"])
            .expect("allowlist");
        forwarder_with(upstream, allowlist.into(), ledger, limits).await
    }

    async fn forwarder_with(
        upstream: SocketAddr,
        allowlist: SharedAllowlist,
        ledger: Ledger,
        limits: Limits,
    ) -> (
        SocketAddr,
        SocketAddr,
        Vec<tokio::task::JoinHandle<io::Result<()>>>,
    ) {
        let forwarder = Arc::new(Forwarder::new(upstream, allowlist, ledger, limits));
        let udp = UdpSocket::bind("127.0.0.1:0").await.expect("udp");
        let udp_address = udp.local_addr().expect("udp address");
        let tcp = TcpListener::bind("127.0.0.1:0").await.expect("tcp");
        let tcp_address = tcp.local_addr().expect("tcp address");
        let tasks = vec![
            tokio::spawn(Arc::clone(&forwarder).serve_udp_from(udp, 7, |_, _| true)),
            tokio::spawn(forwarder.serve_tcp_from(tcp, 7, |_, _| true)),
        ];
        (udp_address, tcp_address, tasks)
    }

    async fn ask_udp(address: SocketAddr, message: &[u8]) -> Vec<u8> {
        let client = UdpSocket::bind("127.0.0.1:0").await.expect("client");
        client.send_to(message, address).await.expect("send");
        let mut buffer = vec![0_u8; MAX_MESSAGE];
        let length = tokio::time::timeout(Duration::from_secs(2), client.recv(&mut buffer))
            .await
            .expect("an answer within two seconds")
            .expect("recv");
        buffer.truncate(length);
        buffer
    }

    async fn ask_tcp(address: SocketAddr, message: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(address).await.expect("connect");
        write_framed(&mut stream, message).await.expect("send");
        let mut length = [0_u8; 2];
        tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut length))
            .await
            .expect("an answer within two seconds")
            .expect("length");
        let mut answer = vec![0_u8; usize::from(u16::from_be_bytes(length))];
        stream.read_exact(&mut answer).await.expect("answer");
        answer
    }

    /// The log's rows, once `expected` of them are there (logging happens
    /// after the reply is sent).
    async fn rows(ledger: &Ledger, expected: usize) -> Vec<serde_json::Value> {
        let path = ledger.path_for(&now_stamp()[..10]);
        for _ in 0..200 {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let rows: Vec<serde_json::Value> = text
                .lines()
                .map(|line| serde_json::from_str(line).expect("json line"))
                .collect();
            if rows.len() >= expected {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the log never reached {expected} rows");
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hearth-egress-dns-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_forwarded_query_is_answered_and_logged() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("logged");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (udp, _, tasks) =
            forwarder(upstream.address, ledger.clone(), Limits::new(4, 1024)).await;

        let reply = ask_udp(udp, &query(9, "Crates.io")).await;
        assert_eq!(parse_answer(&reply, 9).map(|a| a.code), Some(0));
        let rows = rows(&ledger, 1).await;
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["kind"], "dns");
        assert_eq!(rows[0]["slot"], 7);
        assert_eq!(rows[0]["transport"], "udp");
        assert_eq!(rows[0]["name"], "crates.io");
        assert_eq!(rows[0]["status"], 0);
        assert!(rows[0].get("denied").is_none(), "{rows:?}");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn an_unlisted_name_is_refused_logged_and_never_reaches_upstream() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("unlisted");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (udp, tcp, tasks) =
            forwarder(upstream.address, ledger.clone(), Limits::new(4, 1024)).await;

        let over_udp = ask_udp(udp, &query(1, "secret.evil.example")).await;
        let over_tcp = ask_tcp(tcp, &query(2, "secret.evil.example")).await;
        let rows = rows(&ledger, 2).await;
        let seen = upstream
            .udp_queries
            .load(std::sync::atomic::Ordering::SeqCst);
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&over_udp, 1).map(|a| a.code), Some(REFUSED));
        assert_eq!(parse_answer(&over_tcp, 2).map(|a| a.code), Some(REFUSED));
        assert_eq!(seen, 0, "a refused name must not reach upstream");
        assert_eq!(rows.len(), 2, "{rows:?}");
        for row in &rows {
            assert_eq!(row["name"], "secret.evil.example");
            assert_eq!(row["status"], u64::from(REFUSED));
            assert_eq!(row["denied"], "allowlist");
        }
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_name_approved_or_removed_while_running_takes_effect_at_once() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("live-list");
        let ledger = Ledger::open(&dir).expect("ledger");
        let list = |names: &[&str]| Allowlist::parse(names).expect("allowlist");
        let shared = SharedAllowlist::from(list(&["crates.io"]));
        let (udp, _, tasks) = forwarder_with(
            upstream.address,
            shared.clone(),
            ledger,
            Limits::new(4, 1024),
        )
        .await;

        let before = ask_udp(udp, &query(1, "new.example")).await;
        shared.set(list(&["crates.io", "new.example"]));
        let approved = ask_udp(udp, &query(2, "new.example")).await;
        shared.set(list(&["crates.io"]));
        let removed = ask_udp(udp, &query(3, "new.example")).await;
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&before, 1).map(|a| a.code), Some(REFUSED));
        assert_eq!(parse_answer(&approved, 2).map(|a| a.code), Some(0));
        assert_eq!(parse_answer(&removed, 3).map(|a| a.code), Some(REFUSED));
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_refused_name_counts_against_the_minute() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("refused-counts");
        let ledger = Ledger::open(&dir).expect("ledger");
        let limits = Limits::new(4, 1024).with_queries_per_minute(1);
        let (udp, _, tasks) = forwarder(upstream.address, ledger.clone(), limits).await;

        let unlisted = ask_udp(udp, &query(1, "evil.example")).await;
        // A row is written after its reply is sent, so wait for this one: the
        // next query's row could otherwise come first.
        rows(&ledger, 1).await;
        let listed = ask_udp(udp, &query(2, "crates.io")).await;
        let rows = rows(&ledger, 2).await;
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&unlisted, 1).map(|a| a.code), Some(REFUSED));
        assert_eq!(parse_answer(&listed, 2).map(|a| a.code), Some(REFUSED));
        assert_eq!(rows[0]["denied"], "allowlist", "{rows:?}");
        assert_eq!(rows[1]["denied"], "dns_rate", "{rows:?}");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_second_question_cannot_ride_behind_a_listed_one() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("second-question");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (udp, _, tasks) =
            forwarder(upstream.address, ledger.clone(), Limits::new(4, 1024)).await;

        let mut two = query(1, "crates.io");
        two[5] = 2;
        two.extend_from_slice(&query(1, "secret.evil.example")[12..]);
        let client = UdpSocket::bind("127.0.0.1:0").await.expect("client");
        client.send_to(&two, udp).await.expect("send");
        let rows = rows(&ledger, 1).await;
        let seen = upstream
            .udp_queries
            .load(std::sync::atomic::Ordering::SeqCst);
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(seen, 0, "the packet must not reach upstream");
        assert_eq!(rows[0]["denied"], "malformed", "{rows:?}");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_dot_inside_a_label_is_not_a_listed_name() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("dotted-label");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (udp, _, tasks) =
            forwarder(upstream.address, ledger.clone(), Limits::new(4, 1024)).await;

        // One 9-byte label `crates.io`, which reads like the listed name.
        let mut asked = query(1, "");
        let name = [&[9_u8][..], b"crates.io", &[0]].concat();
        asked.splice(12..13, name);
        let refused = ask_udp(udp, &asked).await;
        let rows = rows(&ledger, 1).await;
        let seen = upstream
            .udp_queries
            .load(std::sync::atomic::Ordering::SeqCst);
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&refused, 1).map(|a| a.code), Some(REFUSED));
        assert_eq!(seen, 0, "{rows:?}");
        assert_eq!(rows[0]["name"], "crates\\046io");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn queries_beyond_the_minute_are_refused_without_reaching_upstream() {
        let upstream =
            Upstream::start(|q| answer(q, 0, false, 1), |q| answer(q, 0, false, 1)).await;
        let dir = scratch("limit");
        let ledger = Ledger::open(&dir).expect("ledger");
        let limits = Limits::new(4, 1024).with_queries_per_minute(1);
        let (udp, _, tasks) = forwarder(upstream.address, ledger.clone(), limits).await;

        let first = ask_udp(udp, &query(1, "crates.io")).await;
        let second = ask_udp(udp, &query(2, "crates.io")).await;
        let third = ask_udp(udp, &query(3, "crates.io")).await;
        let rows = rows(&ledger, 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = upstream
            .udp_queries
            .load(std::sync::atomic::Ordering::SeqCst);
        let rows_after = std::fs::read_to_string(ledger.path_for(&now_stamp()[..10]))
            .expect("log")
            .lines()
            .count();
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&first, 1).map(|a| a.code), Some(0));
        assert_eq!(parse_answer(&second, 2).map(|a| a.code), Some(REFUSED));
        assert_eq!(parse_answer(&third, 3).map(|a| a.code), Some(REFUSED));
        assert_eq!(seen, 1, "refused queries must not reach upstream");
        assert_eq!(
            rows.iter()
                .filter(|row| row["denied"] == "dns_rate")
                .count(),
            1,
            "{rows:?}"
        );
        assert_eq!(rows_after, 2, "a flood logs its first refusal only");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn a_truncated_udp_answer_is_retried_over_tcp() {
        let upstream = Upstream::start(|q| answer(q, 0, true, 0), |q| answer(q, 0, false, 3)).await;
        let dir = scratch("tcp");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (udp, tcp, tasks) =
            forwarder(upstream.address, ledger.clone(), Limits::new(4, 1024)).await;

        let asked = query(5, "registry.npmjs.org");
        let cut = ask_udp(udp, &asked).await;
        let whole = ask_tcp(tcp, &asked).await;
        let rows = rows(&ledger, 2).await;
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            parse_answer(&cut, 5),
            Some(Answer {
                code: 0,
                truncated: true
            }),
            "the UDP answer arrives as upstream sent it, TC set"
        );
        assert_eq!(
            parse_answer(&whole, 5),
            Some(Answer {
                code: 0,
                truncated: false
            }),
            "the TCP retry gets the whole answer"
        );
        assert_eq!(u16::from_be_bytes([whole[6], whole[7]]), 3);
        assert!(rows.iter().any(|row| row["transport"] == "tcp"), "{rows:?}");
    }

    #[ignore = "binds a loopback socket; run with --ignored on a host"]
    #[tokio::test]
    async fn an_unanswered_query_gets_servfail() {
        // Nothing listens on this socket's port once it is dropped.
        let silent = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        let address = silent.local_addr().expect("address");
        drop(silent);
        let dir = scratch("servfail");
        let ledger = Ledger::open(&dir).expect("ledger");
        let (_, tcp, tasks) = forwarder(address, ledger.clone(), Limits::new(4, 1024)).await;
        let reply = ask_tcp(tcp, &query(6, "example.com")).await;
        let rows = rows(&ledger, 1).await;
        for task in tasks {
            task.abort();
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(parse_answer(&reply, 6).map(|a| a.code), Some(SERVFAIL));
        assert_eq!(rows[0]["denied"], "upstream");
    }
}
