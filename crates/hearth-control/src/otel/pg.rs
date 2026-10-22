//! Database spans without changing a query: each pooled connection's socket
//! is read, never altered, as PostgreSQL's wire protocol passes through it.
//!
//! - Every exchange that ends in a Sync and executed a statement, and every
//!   simple query, is one span: from its first byte written to its
//!   ReadyForQuery. A statement's first execution starts at its Parse, so
//!   the span covers the prepare round trip too (`hearth.db.prepared`).
//! - The span is named by the statement's summary (`SELECT threads`) and
//!   carries the statement text (parameters stay `$n`), the rows, and the
//!   SQLSTATE of an error. A simple query's text is not kept: it can hold
//!   literal values.
//! - Its parent is the span that checked the connection out of the pool,
//!   noted by the pool's hooks ([`hooks`]). A connection checked out outside
//!   any span records nothing.
//!
//! Only what `tokio-postgres` writes is understood. A message that does not
//! frame stops the reading of that connection; its queries go on untraced.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context as TaskContext, Poll, ready};
use std::time::SystemTime;

use deadpool_postgres::{ClientWrapper, Hook, PoolBuilder};
use opentelemetry::global::BoxedTracer;
use opentelemetry::trace::{
    Span as _, SpanContext, SpanKind, Status, TraceContextExt, Tracer as _,
};
use opentelemetry::{Context, KeyValue, global};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpStream, UnixStream};
use tokio::task::JoinHandle;
use tokio_postgres::config::Host;
use tokio_postgres::{Client, Config, NoTls};
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// How much of a statement's text a span keeps.
const TEXT_LIMIT: usize = 2048;

/// Opens pooled connections whose traffic is read ([`Tapped`]).
pub struct Connect {
    out: Arc<Out>,
}

impl Connect {
    /// Spans go to the global tracer provider ([`super::install`]).
    pub fn new(config: &Config) -> Self {
        Self {
            out: Arc::new(Out {
                tracer: global::tracer(super::SCOPE),
                namespace: config.get_dbname().map(str::to_owned),
            }),
        }
    }
}

type Connected = Result<(Client, JoinHandle<()>), tokio_postgres::Error>;

impl deadpool_postgres::Connect for Connect {
    fn connect(&self, config: &Config) -> Pin<Box<dyn Future<Output = Connected> + Send + '_>> {
        let config = config.clone();
        Box::pin(async move {
            let Ok((socket, server)) = open(&config).await else {
                // tokio-postgres says why in its own words, or connects where
                // this could not; that connection is then not read.
                return plain(&config).await;
            };
            let owner = Arc::new(Owner::new());
            let tapped = Tapped {
                socket,
                exchanges: Exchanges::default(),
                owner: owner.clone(),
                out: self.out.clone(),
                server,
            };
            let (client, connection) = config.connect_raw(tapped, NoTls).await?;
            let task = tokio::spawn(async move {
                let _ = connection.await;
            });
            CREATED.with(|created| *created.borrow_mut() = Some(owner));
            Ok((client, task))
        })
    }
}

async fn plain(config: &Config) -> Connected {
    let (client, connection) = config.connect(NoTls).await?;
    let task = tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok((client, task))
}

/// The first of `config`'s hosts that answers, as tokio-postgres would try
/// them, and its address for spans. Unix sockets and TCP, without TLS (as
/// [`crate::db::pool`]); an explicit `hostaddr` is left to tokio-postgres.
async fn open(config: &Config) -> io::Result<(Socket, String)> {
    if !config.get_hostaddrs().is_empty() {
        return Err(io::Error::other("hostaddr"));
    }
    let ports = config.get_ports();
    let mut failed = io::Error::other("no host");
    for (i, host) in config.get_hosts().iter().enumerate() {
        let port = ports.get(i).or(ports.first()).copied().unwrap_or(5432);
        let attempt = async {
            match host {
                Host::Tcp(name) => {
                    let stream = TcpStream::connect((name.as_str(), port)).await?;
                    stream.set_nodelay(true)?;
                    Ok((Socket::Tcp(stream), name.clone()))
                }
                Host::Unix(dir) => {
                    let path = dir.join(format!(".s.PGSQL.{port}"));
                    let stream = UnixStream::connect(&path).await?;
                    Ok((Socket::Unix(stream), dir.display().to_string()))
                }
            }
        };
        let opened = match config.get_connect_timeout() {
            Some(limit) => tokio::time::timeout(*limit, attempt)
                .await
                .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
            None => attempt.await,
        };
        match opened {
            Ok(opened) => return Ok(opened),
            Err(e) => failed = e,
        }
    }
    Err(failed)
}

enum Socket {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Socket::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Socket::Unix(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Socket::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            Socket::Unix(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Socket::Tcp(s) => Pin::new(s).poll_flush(cx),
            Socket::Unix(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Socket::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Socket::Unix(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// A connection's socket, read in both directions as bytes pass.
struct Tapped {
    socket: Socket,
    exchanges: Exchanges,
    owner: Arc<Owner>,
    out: Arc<Out>,
    server: String,
}

impl AsyncRead for Tapped {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        ready!(Pin::new(&mut this.socket).poll_read(cx, buf))?;
        let (owner, out, server) = (&this.owner, &this.out, &this.server);
        this.exchanges
            .backend(&buf.filled()[before..], SystemTime::now(), &mut |done| {
                out.span(owner, server, done)
            });
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Tapped {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = ready!(Pin::new(&mut this.socket).poll_write(cx, buf))?;
        this.exchanges.frontend(&buf[..written], SystemTime::now());
        Poll::Ready(Ok(written))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}

/// The span a connection's queries belong to (that of its last checkout),
/// and the connection's number in this process (`hearth.db.connection`).
struct Owner {
    span: Mutex<Option<SpanContext>>,
    connection: i64,
}

impl Owner {
    fn new() -> Self {
        static OPENED: AtomicI64 = AtomicI64::new(0);
        Self {
            span: Mutex::new(None),
            connection: OPENED.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }

    /// The current span takes this connection.
    fn claim(&self) {
        let cx = tracing::Span::current().context();
        let span = cx.span();
        let current = span.span_context();
        let parent = (current.is_valid() && current.is_sampled()).then(|| current.clone());
        *self.span.lock().unwrap_or_else(PoisonError::into_inner) = parent;
    }

    fn parent(&self) -> Option<SpanContext> {
        self.span
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

thread_local! {
    /// The connection [`Connect`] just opened on this thread, until the
    /// pool's first post-create hook takes it: it runs in the same poll as
    /// the connect it follows, so on the same thread, with nothing between.
    static CREATED: RefCell<Option<Arc<Owner>>> = const { RefCell::new(None) };
}

/// Each pooled client's owner, by the address of its statement cache: the
/// one thing of its own a pool hook can see.
static OWNERS: Mutex<Vec<(usize, Weak<Owner>)>> = Mutex::new(Vec::new());

fn key(client: &ClientWrapper) -> usize {
    Arc::as_ptr(&client.statement_cache) as usize
}

/// Pool hooks that note the span each checkout serves. Add them before any
/// other post-create hook ([`CREATED`]).
pub fn hooks(builder: PoolBuilder) -> PoolBuilder {
    builder
        .post_create(Hook::sync_fn(|client, _| {
            if let Some(owner) = CREATED.with(|created| created.borrow_mut().take()) {
                owner.claim();
                let key = key(client);
                let mut owners = OWNERS.lock().unwrap_or_else(PoisonError::into_inner);
                owners.retain(|(k, o)| *k != key && o.strong_count() > 0);
                owners.push((key, Arc::downgrade(&owner)));
            }
            Ok(())
        }))
        .post_recycle(Hook::sync_fn(|client, _| {
            let key = key(client);
            let owner = OWNERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(k, _)| *k == key)
                .and_then(|(_, owner)| owner.upgrade());
            if let Some(owner) = owner {
                owner.claim();
            }
            Ok(())
        }))
}

/// Where spans go, and what they say about the database.
struct Out {
    tracer: BoxedTracer,
    namespace: Option<String>,
}

impl Out {
    fn span(&self, owner: &Owner, server: &str, done: Done) {
        let Some(parent) = owner.parent() else {
            return;
        };
        let (operation, collection) = summary(&done.text);
        let name = match &collection {
            Some(collection) => format!("{operation} {collection}"),
            None => operation.clone(),
        };
        let mut attributes = vec![
            KeyValue::new("db.system.name", "postgresql"),
            KeyValue::new("db.operation.name", operation),
            KeyValue::new("db.query.summary", name.clone()),
            KeyValue::new("server.address", server.to_owned()),
            KeyValue::new("hearth.db.connection", owner.connection),
        ];
        if let Some(collection) = collection {
            attributes.push(KeyValue::new("db.collection.name", collection));
        }
        if let Some(namespace) = &self.namespace {
            attributes.push(KeyValue::new("db.namespace", namespace.clone()));
        }
        if !done.simple {
            attributes.push(KeyValue::new(
                "db.query.text",
                cut(&done.text, TEXT_LIMIT).to_owned(),
            ));
        }
        if let Some(rows) = done.rows {
            attributes.push(KeyValue::new(
                "db.response.returned_rows",
                i64::try_from(rows).unwrap_or(i64::MAX),
            ));
        }
        if done.prepared {
            attributes.push(KeyValue::new("hearth.db.prepared", true));
        }
        if let Some(code) = &done.sqlstate {
            attributes.push(KeyValue::new("db.response.status_code", code.clone()));
            attributes.push(KeyValue::new("error.type", code.clone()));
        }
        let builder = self
            .tracer
            .span_builder(name)
            .with_kind(SpanKind::Client)
            .with_start_time(done.start)
            .with_attributes(attributes);
        let mut span = self
            .tracer
            .build_with_context(builder, &Context::new().with_remote_span_context(parent));
        if let Some(code) = done.sqlstate {
            span.set_status(Status::error(format!("SQLSTATE {code}")));
        }
        span.end_with_timestamp(done.end);
    }
}

fn cut(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// The operation and the table a statement works on, which name its span:
/// `SELECT threads`, `INSERT thread_events`, `BEGIN`. A table named outside
/// any parentheses wins over one in a subquery or a function's arguments
/// (`extract(epoch FROM at)`).
fn summary(text: &str) -> (String, Option<String>) {
    let words = words(text);
    let Some(&(_, first)) = words.first() else {
        return ("QUERY".into(), None);
    };
    let mut operation = first.to_ascii_uppercase();
    if operation == "START" {
        operation = "START TRANSACTION".into();
    }
    let rest = &words[1..];
    let not = |keyword: &'static str| move |word: &&str| !word.eq_ignore_ascii_case(keyword);
    let mut plain = rest.iter().map(|&(_, word)| word);
    let target = match operation.as_str() {
        "INSERT" => after(rest, "INTO", Some(0)),
        "DELETE" => after(rest, "FROM", Some(0)),
        "UPDATE" => plain.find(not("ONLY")),
        "LOCK" => plain.find(|w| not("TABLE")(w) && not("ONLY")(w)),
        "SELECT" | "WITH" => after(rest, "FROM", Some(0)).or_else(|| after(rest, "FROM", None)),
        _ => None,
    };
    (operation, target.map(|t| t.trim_matches('"').to_owned()))
}

/// A statement's words, each with how many parentheses enclose it.
fn words(text: &str) -> Vec<(u32, &str)> {
    let mut words = Vec::new();
    let (mut depth, mut start) = (0u32, None);
    for (i, c) in text.char_indices() {
        if c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';') {
            if let Some(from) = start.take() {
                words.push((depth, &text[from..i]));
            }
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(from) = start {
        words.push((depth, &text[from..]));
    }
    words
}

/// The word after the first `keyword` (at `depth`, or at any) that does not
/// open a subquery.
fn after<'a>(words: &[(u32, &'a str)], keyword: &str, depth: Option<u32>) -> Option<&'a str> {
    let at = |d: u32| depth.is_none_or(|depth| depth == d);
    let mut words = words.iter();
    loop {
        words.find(|&&(d, word)| at(d) && word.eq_ignore_ascii_case(keyword))?;
        match words.next()? {
            (_, word) if word.eq_ignore_ascii_case("SELECT") => continue,
            &(_, word) => return Some(word),
        }
    }
}

/// A finished query: one span.
#[derive(Debug, PartialEq)]
struct Done {
    start: SystemTime,
    end: SystemTime,
    text: Arc<str>,
    /// A simple query, whose text may hold literal values.
    simple: bool,
    /// Its statement was prepared in an earlier round trip, which the span
    /// covers.
    prepared: bool,
    rows: Option<u64>,
    sqlstate: Option<String>,
}

/// What one connection's traffic means, read from both directions.
struct Exchanges {
    front: Framer,
    back: Framer,
    statements: HashMap<String, Statement>,
    /// The exchange being written, until its Sync.
    writing: Option<Exchange>,
    /// Exchanges written and not yet answered, in order.
    sent: VecDeque<Exchange>,
    next: u64,
    lost: bool,
}

impl Default for Exchanges {
    fn default() -> Self {
        Self {
            // The startup message has no type byte.
            front: Framer {
                untyped: true,
                ..Framer::default()
            },
            back: Framer::default(),
            statements: HashMap::new(),
            writing: None,
            sent: VecDeque::new(),
            next: 0,
            lost: false,
        }
    }
}

struct Statement {
    text: Arc<str>,
    /// The exchange that parsed it and when it started, until its first
    /// execution takes it.
    parsed: Option<(u64, SystemTime)>,
}

enum Shape {
    Startup,
    Extended,
    Simple(Arc<str>),
}

struct Exchange {
    id: u64,
    started: SystemTime,
    shape: Shape,
    /// The statement it binds, and when that statement's first execution
    /// starts.
    bound: Option<(Arc<str>, SystemTime, bool)>,
    /// The text of a statement it parses, for a parse that fails.
    parses: Option<Arc<str>>,
    executes: bool,
    rows: Option<u64>,
    data_rows: u64,
    sqlstate: Option<String>,
}

impl Exchanges {
    /// Bytes written to the server.
    fn frontend(&mut self, bytes: &[u8], now: SystemTime) {
        if self.lost {
            return;
        }
        let mut front = std::mem::take(&mut self.front);
        front.feed(bytes, frontend_keep, |kind, body| {
            self.client_message(kind, body, now)
        });
        self.lost |= front.broken;
        self.front = front;
    }

    /// Bytes read from the server; `done` gets each query it finishes.
    fn backend(&mut self, bytes: &[u8], now: SystemTime, done: &mut dyn FnMut(Done)) {
        if self.lost {
            return;
        }
        let mut back = std::mem::take(&mut self.back);
        back.feed(bytes, backend_keep, |kind, body| {
            self.server_message(kind, body, now, done)
        });
        self.lost |= back.broken;
        self.back = back;
        if self.lost {
            self.sent.clear();
            self.statements.clear();
        }
    }

    fn exchange(&mut self, shape: Shape, now: SystemTime) -> Exchange {
        self.next += 1;
        Exchange {
            id: self.next,
            started: now,
            shape,
            bound: None,
            parses: None,
            executes: false,
            rows: None,
            data_rows: 0,
            sqlstate: None,
        }
    }

    fn writing(&mut self, now: SystemTime) -> &mut Exchange {
        if self.writing.is_none() {
            self.writing = Some(self.exchange(Shape::Extended, now));
        }
        self.writing.as_mut().expect("just set")
    }

    fn client_message(&mut self, kind: u8, body: &[u8], now: SystemTime) {
        let mut fields = Fields(body);
        match kind {
            STARTUP => {
                let startup = self.exchange(Shape::Startup, now);
                self.sent.push_back(startup);
            }
            b'Q' => {
                let simple = self.exchange(Shape::Simple(fields.text().into()), now);
                self.sent.push_back(simple);
            }
            b'P' => {
                let name = fields.text();
                let text: Arc<str> = fields.text().into();
                let writing = self.writing(now);
                writing.parses = Some(text.clone());
                let parsed = Some((writing.id, writing.started));
                self.statements.insert(name, Statement { text, parsed });
            }
            b'B' => {
                let _portal = fields.text();
                let statement = fields.text();
                let writing = self.writing(now);
                let (id, started) = (writing.id, writing.started);
                let bound = self.statements.get_mut(&statement).map(|s| {
                    let earlier = s.parsed.take().filter(|(by, _)| *by != id);
                    let start = earlier.map_or(started, |(_, at)| at);
                    (s.text.clone(), start, earlier.is_some())
                });
                self.writing(now).bound = bound;
            }
            b'E' => self.writing(now).executes = true,
            b'C' => {
                if fields.byte() == Some(b'S') {
                    self.statements.remove(&fields.text());
                }
                self.writing(now);
            }
            b'D' | b'H' => {
                self.writing(now);
            }
            b'S' => {
                let exchange = match self.writing.take() {
                    Some(exchange) => exchange,
                    None => self.exchange(Shape::Extended, now),
                };
                self.sent.push_back(exchange);
            }
            // Passwords, copy data, terminate.
            _ => {}
        }
    }

    fn server_message(
        &mut self,
        kind: u8,
        body: &[u8],
        now: SystemTime,
        done: &mut dyn FnMut(Done),
    ) {
        match kind {
            b'Z' => match self.sent.pop_front() {
                Some(exchange) => {
                    if let Some(finished) = exchange.finish(now) {
                        done(finished);
                    }
                }
                // An answer to nothing: this reading is out of step.
                None => self.lost = true,
            },
            b'C' => {
                if let (Some(exchange), Some(rows)) =
                    (self.sent.front_mut(), rows_of(&Fields(body).text()))
                {
                    exchange.rows = Some(exchange.rows.unwrap_or(0).saturating_add(rows));
                }
            }
            b'D' => {
                if let Some(exchange) = self.sent.front_mut() {
                    exchange.data_rows += 1;
                }
            }
            b'E' => {
                if let Some(exchange) = self.sent.front_mut()
                    && exchange.sqlstate.is_none()
                {
                    exchange.sqlstate = error_code(body);
                }
            }
            _ => {}
        }
    }
}

impl Exchange {
    fn finish(self, end: SystemTime) -> Option<Done> {
        let rows = self.rows.or((self.data_rows > 0).then_some(self.data_rows));
        match self.shape {
            Shape::Startup => None,
            Shape::Simple(text) => Some(Done {
                start: self.started,
                end,
                text,
                simple: true,
                prepared: false,
                rows,
                sqlstate: self.sqlstate,
            }),
            // A statement that failed to prepare never executes: its error
            // is still a query's.
            Shape::Extended if !self.executes => Some(Done {
                start: self.started,
                end,
                text: self.parses?,
                simple: false,
                prepared: false,
                rows: None,
                sqlstate: Some(self.sqlstate?),
            }),
            Shape::Extended => {
                let (text, start, prepared) = self.bound?;
                Some(Done {
                    start,
                    end,
                    text,
                    simple: false,
                    prepared,
                    rows,
                    sqlstate: self.sqlstate,
                })
            }
        }
    }
}

/// The rows a command tag reports (`SELECT 5`, `INSERT 0 1`), if any.
fn rows_of(tag: &str) -> Option<u64> {
    let mut words = tag.split_whitespace();
    let command = words.next()?;
    let counts = matches!(
        command,
        "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "FETCH" | "MOVE"
    );
    counts.then(|| words.last()?.parse().ok()).flatten()
}

/// The SQLSTATE of an ErrorResponse (its `C` field).
fn error_code(body: &[u8]) -> Option<String> {
    let mut fields = Fields(body);
    loop {
        match fields.byte()? {
            0 => return None,
            b'C' => return Some(fields.text()),
            _ => {
                fields.text();
            }
        }
    }
}

/// The type of the untyped startup message.
const STARTUP: u8 = 0;

/// How much of a client message's body is kept: statement text and names.
fn frontend_keep(kind: u8) -> usize {
    match kind {
        b'P' | b'Q' => 8192,
        b'B' | b'C' => 256,
        _ => 0,
    }
}

/// How much of a server message's body is kept: command tags and the start
/// of an error (its SQLSTATE comes before its message).
fn backend_keep(kind: u8) -> usize {
    match kind {
        b'C' => 64,
        b'E' => 512,
        _ => 0,
    }
}

/// Splits a byte stream into messages: a type byte, a length that counts
/// itself, and a body, of which only a prefix is kept.
#[derive(Default)]
struct Framer {
    /// The next message has no type byte (the startup message).
    untyped: bool,
    header: [u8; 5],
    have: usize,
    kind: u8,
    /// Body bytes still to come, while in a body.
    left: Option<usize>,
    keep: usize,
    body: Vec<u8>,
    broken: bool,
}

impl Framer {
    fn feed(&mut self, mut data: &[u8], keep: fn(u8) -> usize, mut message: impl FnMut(u8, &[u8])) {
        while !data.is_empty() && !self.broken {
            if let Some(left) = self.left {
                let take = left.min(data.len());
                let room = self.keep.saturating_sub(self.body.len()).min(take);
                self.body.extend_from_slice(&data[..room]);
                data = &data[take..];
                if left == take {
                    self.left = None;
                    message(self.kind, &self.body);
                    self.body.clear();
                } else {
                    self.left = Some(left - take);
                }
                continue;
            }
            let need = if self.untyped { 4 } else { 5 };
            let take = (need - self.have).min(data.len());
            self.header[self.have..self.have + take].copy_from_slice(&data[..take]);
            self.have += take;
            data = &data[take..];
            if self.have < need {
                break;
            }
            let (kind, length) = if self.untyped {
                (STARTUP, &self.header[..4])
            } else {
                (self.header[0], &self.header[1..5])
            };
            let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]);
            self.have = 0;
            self.untyped = false;
            let Some(body) = (length as usize).checked_sub(4) else {
                self.broken = true;
                break;
            };
            self.kind = kind;
            self.keep = keep(kind);
            if body == 0 {
                message(kind, &[]);
            } else {
                self.left = Some(body);
            }
        }
    }
}

/// Reads the fields of a message body in order.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    /// A NUL-terminated string (or the rest, when the kept prefix cut it).
    fn text(&mut self) -> String {
        let end = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        let text = String::from_utf8_lossy(&self.0[..end]).into_owned();
        self.0 = self.0.get(end + 1..).unwrap_or_default();
        text
    }

    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(second: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(second)
    }

    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn cstr(text: &str) -> Vec<u8> {
        let mut out = text.as_bytes().to_vec();
        out.push(0);
        out
    }

    fn startup() -> Vec<u8> {
        let body = [
            &196608u32.to_be_bytes()[..],
            &cstr("user"),
            &cstr("hearth"),
            &[0],
        ]
        .concat();
        let mut out = (body.len() as u32 + 4).to_be_bytes().to_vec();
        out.extend_from_slice(&body);
        out
    }

    fn parse(name: &str, sql: &str) -> Vec<u8> {
        message(b'P', &[cstr(name), cstr(sql), vec![0, 0]].concat())
    }

    fn bind(statement: &str) -> Vec<u8> {
        message(
            b'B',
            &[cstr(""), cstr(statement), vec![0, 0, 0, 0, 0, 0]].concat(),
        )
    }

    fn execute() -> Vec<u8> {
        message(b'E', &[cstr(""), vec![0, 0, 0, 0]].concat())
    }

    fn describe(name: &str) -> Vec<u8> {
        message(b'D', &[vec![b'S'], cstr(name)].concat())
    }

    fn close(name: &str) -> Vec<u8> {
        message(b'C', &[vec![b'S'], cstr(name)].concat())
    }

    fn sync() -> Vec<u8> {
        message(b'S', &[])
    }

    fn ready() -> Vec<u8> {
        message(b'Z', b"I")
    }

    fn complete(tag: &str) -> Vec<u8> {
        message(b'C', &cstr(tag))
    }

    fn row(size: usize) -> Vec<u8> {
        message(b'D', &vec![7; size])
    }

    fn error(code: &str) -> Vec<u8> {
        let body = [
            vec![b'S'],
            cstr("ERROR"),
            vec![b'C'],
            cstr(code),
            vec![b'M'],
            cstr("relation \"secret_values\" does not exist"),
            vec![0],
        ]
        .concat();
        message(b'E', &body)
    }

    /// A connection after its startup, fed one byte at a time so every
    /// message is split across reads and writes.
    struct Wire {
        exchanges: Exchanges,
        done: Vec<Done>,
    }

    impl Wire {
        fn new() -> Self {
            let mut wire = Wire {
                exchanges: Exchanges::default(),
                done: Vec::new(),
            };
            wire.client(at(0), &[startup()]);
            wire.server(
                at(0),
                &[
                    message(b'R', &[0, 0, 0, 0]),
                    message(b'K', &[0; 8]),
                    ready(),
                ],
            );
            wire
        }

        fn client(&mut self, now: SystemTime, messages: &[Vec<u8>]) {
            for byte in messages.concat() {
                self.exchanges.frontend(&[byte], now);
            }
        }

        fn server(&mut self, now: SystemTime, messages: &[Vec<u8>]) {
            let done = &mut self.done;
            for byte in messages.concat() {
                self.exchanges.backend(&[byte], now, &mut |d| done.push(d));
            }
        }
    }

    const SQL: &str = "SELECT id FROM threads WHERE team_id = $1";

    #[test]
    fn a_prepared_query_is_one_span_from_its_parse_with_its_rows() {
        let mut wire = Wire::new();
        assert!(wire.done.is_empty(), "the startup is not a query");
        wire.client(at(1), &[parse("s1", SQL), describe("s1"), sync()]);
        wire.server(at(2), &[message(b'1', &[]), message(b'n', &[]), ready()]);
        assert!(wire.done.is_empty(), "a prepare alone is not a query");
        wire.client(at(3), &[bind("s1"), execute(), sync()]);
        wire.server(
            at(4),
            &[
                message(b'2', &[]),
                row(3),
                row(3),
                complete("SELECT 2"),
                ready(),
            ],
        );
        wire.client(at(5), &[close("s1"), sync()]);
        wire.server(at(6), &[message(b'3', &[]), ready()]);
        assert_eq!(
            wire.done,
            vec![Done {
                start: at(1),
                end: at(4),
                text: SQL.into(),
                simple: false,
                prepared: true,
                rows: Some(2),
                sqlstate: None,
            }]
        );
    }

    #[test]
    fn a_statement_run_again_starts_at_its_bind() {
        let mut wire = Wire::new();
        wire.client(at(1), &[parse("s1", SQL), describe("s1"), sync()]);
        wire.server(at(2), &[ready()]);
        for second in [3, 5] {
            wire.client(at(second), &[bind("s1"), execute(), sync()]);
            wire.server(at(second + 1), &[complete("SELECT 0"), ready()]);
        }
        let spans: Vec<_> = wire
            .done
            .iter()
            .map(|d| (d.start, d.end, d.prepared))
            .collect();
        assert_eq!(spans, vec![(at(1), at(4), true), (at(5), at(6), false)]);
    }

    #[test]
    fn pipelined_exchanges_are_answered_in_order() {
        let mut wire = Wire::new();
        wire.client(
            at(1),
            &[
                parse("", "UPDATE threads SET state = $1"),
                bind(""),
                execute(),
                sync(),
                parse("", "INSERT INTO thread_events VALUES ($1)"),
                bind(""),
                execute(),
                sync(),
            ],
        );
        wire.server(at(2), &[complete("UPDATE 3"), ready()]);
        wire.server(at(3), &[complete("INSERT 0 1"), ready()]);
        let spans: Vec<_> = wire
            .done
            .iter()
            .map(|d| (summary(&d.text).0, d.rows, d.end, d.prepared))
            .collect();
        assert_eq!(
            spans,
            vec![
                ("UPDATE".into(), Some(3), at(2), false),
                ("INSERT".into(), Some(1), at(3), false),
            ]
        );
    }

    #[test]
    fn an_error_keeps_its_sqlstate_and_never_its_message() {
        let mut wire = Wire::new();
        wire.client(
            at(1),
            &[
                parse("", "SELECT * FROM secret_values"),
                bind(""),
                execute(),
                sync(),
            ],
        );
        wire.server(at(2), &[error("42P01"), ready()]);
        let done = &wire.done[0];
        assert_eq!(done.sqlstate.as_deref(), Some("42P01"));
        assert!(!format!("{done:?}").contains("does not exist"), "{done:?}");
        // The connection goes on after an error.
        wire.client(at(3), &[message(b'Q', &cstr("BEGIN"))]);
        wire.server(at(4), &[complete("BEGIN"), ready()]);
        assert_eq!(wire.done.len(), 2);
        assert!(wire.done[1].simple);
        assert_eq!(wire.done[1].rows, None);
    }

    #[test]
    fn a_statement_that_fails_to_prepare_is_a_query_with_its_error() {
        let mut wire = Wire::new();
        wire.client(
            at(1),
            &[
                parse("s1", "SELECT * FROM secret_values"),
                describe("s1"),
                sync(),
            ],
        );
        wire.server(at(2), &[error("42P01"), ready()]);
        assert_eq!(
            wire.done,
            vec![Done {
                start: at(1),
                end: at(2),
                text: "SELECT * FROM secret_values".into(),
                simple: false,
                prepared: false,
                rows: None,
                sqlstate: Some("42P01".into()),
            }]
        );
    }

    #[test]
    fn a_large_row_is_skipped_not_kept() {
        let mut wire = Wire::new();
        wire.client(at(1), &[parse("", SQL), bind(""), execute(), sync()]);
        let big = row(4 << 20);
        wire.exchanges
            .backend(&big, at(2), &mut |_| panic!("not finished yet"));
        assert!(
            wire.exchanges.back.body.capacity() <= 512,
            "a row body is not buffered"
        );
        wire.server(at(2), &[complete("SELECT 1"), ready()]);
        assert_eq!(wire.done[0].rows, Some(1));
    }

    #[test]
    fn a_message_that_does_not_frame_stops_the_reading() {
        let mut wire = Wire::new();
        wire.server(at(1), &[vec![b'C', 0, 0, 0, 2]]);
        wire.client(at(2), &[parse("", SQL), bind(""), execute(), sync()]);
        wire.server(at(3), &[complete("SELECT 1"), ready()]);
        assert!(wire.done.is_empty());
        let mut lost = Wire::new();
        lost.server(at(1), &[ready()]);
        lost.client(at(2), &[parse("", SQL), bind(""), execute(), sync()]);
        lost.server(at(3), &[ready()]);
        assert!(
            lost.done.is_empty(),
            "an answer to nothing stops the reading"
        );
    }

    #[test]
    fn statements_are_named_by_operation_and_table() {
        let cases = [
            (
                "SELECT t.mode, c.state FROM threads t JOIN thread_tool_calls c ON true",
                "SELECT",
                Some("threads"),
            ),
            (
                "select (SELECT payload FROM thread_events LIMIT 1), (SELECT 1)",
                "SELECT",
                Some("thread_events"),
            ),
            (
                "SELECT coalesce(x, false) FROM (SELECT 1 AS x) s",
                "SELECT",
                None,
            ),
            (
                "INSERT INTO thread_events (thread_id) VALUES ($1)",
                "INSERT",
                Some("thread_events"),
            ),
            (
                "UPDATE ONLY threads SET state = $1",
                "UPDATE",
                Some("threads"),
            ),
            (
                "DELETE FROM \"web_sessions\" WHERE id = $1",
                "DELETE",
                Some("web_sessions"),
            ),
            ("  SELECT pg_advisory_xact_lock($1)", "SELECT", None),
            (
                "LOCK TABLE machines IN SHARE MODE",
                "LOCK",
                Some("machines"),
            ),
            (
                "SELECT seq, extract(epoch FROM at)::bigint FROM thread_events",
                "SELECT",
                Some("thread_events"),
            ),
            (
                "WITH RECURSIVE up AS (SELECT id FROM threads) SELECT id FROM up",
                "WITH",
                Some("up"),
            ),
            ("BEGIN", "BEGIN", None),
            (
                "START TRANSACTION ISOLATION LEVEL SERIALIZABLE",
                "START TRANSACTION",
                None,
            ),
            ("", "QUERY", None),
        ];
        for (sql, operation, table) in cases {
            assert_eq!(
                summary(sql),
                (operation.to_owned(), table.map(str::to_owned)),
                "{sql}"
            );
        }
    }
}
