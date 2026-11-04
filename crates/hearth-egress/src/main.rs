//! The `hearth-egress` binary: one proxy listener and one resolver per running
//! machine.
//!
//! This is what the root-owned systemd unit runs. It reads
//! `/etc/hearth/egress.toml` (or the path given as its argument), listens on
//! the events socket for `hearth-host`'s slot events, opens the listeners of
//! every machine already running, and stays up until the unit stops it. A
//! running machine's listeners are its proxy port and UDP and TCP port 53, all
//! on its host-side address. A host without the config file has no reason to
//! run this unit at all: no file means no listener and no rule.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use hearth_egress::allowlist::{Allowlist, SharedAllowlist, effective, read_approved};
use hearth_egress::config::{
    Config, DNS_PORT, EVENTS_SOCKET, Egress, PROXY_PORT, SLOT_IMAGE_DIR, STATE_DIR,
};
use hearth_egress::dns::Forwarder;
use hearth_egress::guard::SystemResolver;
use hearth_egress::ledger::Ledger;
use hearth_egress::limits::Limits;
use hearth_egress::proxy::Proxy;
use hearth_egress::slots::{Event, host_ip, serve_events, slots_up};
use tokio::task::JoinSet;

const DEFAULT_CONFIG: &str = "/etc/hearth/egress.toml";
const BIND_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);
/// How long a slot's listeners wait for its address. `hearth-host` sends
/// `up` after the address is added, so this only covers a race with a
/// restart; a slot whose address never appears is given up on.
const BIND_ATTEMPTS: usize = 30;
/// How often the approved names are read without being told to.
const REREAD_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

fn main() -> ExitCode {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_CONFIG.to_owned());
    let path = std::env::var("HEARTH_EGRESS_CONFIG").unwrap_or(path);

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("hearth-egress: cannot start the runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(&path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hearth-egress: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::load(path)?;
    // A bad approved file costs the approved names, never the operator's own.
    let base = config.egress.allow.clone();
    let approved = read_approved(Path::new(STATE_DIR)).unwrap_or_else(|err| {
        eprintln!("hearth-egress: ignoring the approved names: {err}");
        Vec::new()
    });
    let allowlist = SharedAllowlist::from(effective(&base, &approved)?);
    let ledger = Ledger::open(STATE_DIR)?;
    let resolv_conf = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let upstream = config.egress.upstream(&resolv_conf)?;
    println!(
        "hearth-egress: {} allowlist entries, proxy port {PROXY_PORT}, resolver {upstream}, log {}",
        allowlist.current().len(),
        ledger.dir().display()
    );

    let events = bind_events(Path::new(EVENTS_SOCKET))?;
    let slots = Arc::new(Slots {
        settings: Settings {
            egress: config.egress,
            base,
            allowlist,
            ledger,
            upstream,
            config_path: path.to_owned(),
        },
        running: Mutex::new(HashMap::new()),
    });

    // Machines already running when the unit (re)started.
    let addresses = tokio::process::Command::new("ip")
        .args(["-j", "-4", "addr", "show"])
        .output()
        .await;
    match addresses {
        Ok(output) if output.status.success() => {
            for slot in slots_up(&String::from_utf8_lossy(&output.stdout)) {
                slots.apply(Event::Up(slot));
            }
        }
        Ok(output) => eprintln!(
            "hearth-egress: `ip addr show` failed ({}); waiting for events",
            output.status
        ),
        Err(err) => eprintln!("hearth-egress: cannot run `ip`: {err}; waiting for events"),
    }

    // An event can be missed while this process restarts or a write fails, so
    // the file is also read on a timer: this bounds how long a removal can wait.
    let rereading = Arc::clone(&slots);
    tokio::spawn(async move {
        let mut every = tokio::time::interval(REREAD_EVERY);
        loop {
            every.tick().await;
            rereading.apply(Event::Reload);
        }
    });

    let applied = Arc::clone(&slots);
    tokio::select! {
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            Ok(())
        }
        ended = serve_events(events, move |event| applied.apply(event)) => {
            Err(format!("the events socket failed: {}", ended.err().map_or_else(String::new, |err| err.to_string())).into())
        }
    }
}

/// Binds the events socket, replacing a stale one, readable only by root:
/// whoever can write to it decides which addresses this process listens on.
fn bind_events(path: &Path) -> std::io::Result<tokio::net::UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}

/// What every slot's listeners are built from.
struct Settings {
    egress: Egress,
    /// The operator's own entries, which approved names add to.
    base: Vec<String>,
    allowlist: SharedAllowlist,
    ledger: Ledger,
    upstream: SocketAddr,
    config_path: String,
}

/// The running machines and their listener tasks. Dropping a slot's
/// `JoinSet` aborts its listeners, which closes their sockets.
struct Slots {
    settings: Settings,
    running: Mutex<HashMap<u16, JoinSet<()>>>,
}

impl Slots {
    fn apply(&self, event: Event) {
        if event == Event::Reload {
            self.reload();
            return;
        }
        let mut running = self.running.lock().expect("hearth-egress slots");
        match event {
            Event::Up(slot) => {
                if running.contains_key(&slot) {
                    return;
                }
                running.insert(slot, self.listen(slot));
                println!("hearth-egress: slot {slot} up");
            }
            Event::Down(slot) => {
                if running.remove(&slot).is_some() {
                    println!("hearth-egress: slot {slot} down");
                }
            }
            Event::Reload => {}
        }
    }

    /// Puts the approved names in force, or says why not.
    fn reload(&self) {
        let settings = &self.settings;
        if let Err(err) = settings
            .allowlist
            .reload(&settings.base, Path::new(STATE_DIR))
        {
            eprintln!("hearth-egress: keeping the last allowlist: {err}");
        }
    }

    /// This slot's list and budget: its class's, or the ordinary ones. A class
    /// whose list will not parse cannot happen after validation, and would fall
    /// to an empty list rather than to a wider one.
    fn policy(&self, slot: u16) -> (SharedAllowlist, Limits) {
        let settings = &self.settings;
        let image = std::fs::read_to_string(Path::new(SLOT_IMAGE_DIR).join(slot.to_string())).ok();
        match settings.egress.class_for(image.as_deref().map(str::trim)) {
            Some(class) => {
                println!("hearth-egress: slot {slot} is class {}", class.name);
                let list = Allowlist::parse(&class.allow).unwrap_or_else(|err| {
                    eprintln!("hearth-egress: class {}: {err}", class.name);
                    Allowlist::parse(&[] as &[&str]).expect("an empty list parses")
                });
                (
                    SharedAllowlist::from(list),
                    Limits::new(class.max_tunnels, class.bytes_per_minute)
                        .with_queries_per_minute(class.dns_per_minute),
                )
            }
            None => (
                settings.allowlist.clone(),
                Limits::new(
                    settings.egress.max_tunnels,
                    settings.egress.bytes_per_minute,
                )
                .with_queries_per_minute(settings.egress.dns_per_minute),
            ),
        }
    }

    /// Opens one slot's proxy and resolver, sharing one budget.
    fn listen(&self, slot: u16) -> JoinSet<()> {
        let settings = &self.settings;
        let ip = std::net::IpAddr::V4(host_ip(slot));
        let (allowlist, limits) = self.policy(slot);
        let limits = Arc::new(limits);
        let proxy = Arc::new(Proxy::new(
            allowlist.clone(),
            SystemResolver,
            settings.ledger.clone(),
            Arc::clone(&limits),
            settings.config_path.clone(),
        ));
        let forwarder = Arc::new(Forwarder::new(
            settings.upstream,
            allowlist,
            settings.ledger.clone(),
            limits,
        ));
        let proxy_at = SocketAddr::new(ip, PROXY_PORT);
        let dns_at = SocketAddr::new(ip, DNS_PORT);

        let mut tasks = JoinSet::new();
        tasks.spawn(report(slot, "proxy", async move {
            let listener = bind_with_retry(
                || tokio::net::TcpListener::bind(proxy_at),
                BIND_RETRY_DELAY,
                BIND_ATTEMPTS,
            )
            .await?;
            proxy.serve(listener, slot).await
        }));
        let udp_forwarder = Arc::clone(&forwarder);
        tasks.spawn(report(slot, "udp resolver", async move {
            let socket = bind_with_retry(
                || tokio::net::UdpSocket::bind(dns_at),
                BIND_RETRY_DELAY,
                BIND_ATTEMPTS,
            )
            .await?;
            udp_forwarder.serve_udp(socket, slot).await
        }));
        tasks.spawn(report(slot, "tcp resolver", async move {
            let listener = bind_with_retry(
                || tokio::net::TcpListener::bind(dns_at),
                BIND_RETRY_DELAY,
                BIND_ATTEMPTS,
            )
            .await?;
            forwarder.serve_tcp(listener, slot).await
        }));
        tasks
    }
}

/// Runs one listener and says why it ended. A failed listener costs that
/// machine that one service; it never takes the others down.
async fn report(
    slot: u16,
    what: &'static str,
    listener: impl std::future::Future<Output = std::io::Result<()>>,
) {
    if let Err(err) = listener.await {
        eprintln!("hearth-egress: slot {slot} {what} stopped: {err}");
    }
}

async fn bind_with_retry<T, F, Fut>(
    mut bind: F,
    delay: std::time::Duration,
    attempts: usize,
) -> std::io::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<T>>,
{
    let mut left = attempts.max(1);
    loop {
        match bind().await {
            Err(err) if err.kind() == std::io::ErrorKind::AddrNotAvailable && left > 1 => {
                left -= 1;
                tokio::time::sleep(delay).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Duration;

    use super::bind_with_retry;

    #[tokio::test]
    async fn absent_address_is_retried_until_available() {
        let mut attempts = 0;
        let result = bind_with_retry(
            || {
                attempts += 1;
                std::future::ready(if attempts < 3 {
                    Err(io::Error::from(io::ErrorKind::AddrNotAvailable))
                } else {
                    Ok(42)
                })
            },
            Duration::from_millis(1),
            10,
        )
        .await;
        assert_eq!(result.expect("listener should recover"), 42);
        assert_eq!(attempts, 3);
    }

    #[tokio::test]
    async fn an_address_that_never_appears_is_given_up_on() {
        let mut attempts = 0;
        let result: io::Result<()> = bind_with_retry(
            || {
                attempts += 1;
                std::future::ready(Err(io::Error::from(io::ErrorKind::AddrNotAvailable)))
            },
            Duration::from_millis(1),
            4,
        )
        .await;
        assert_eq!(
            result.expect_err("must give up").kind(),
            io::ErrorKind::AddrNotAvailable
        );
        assert_eq!(attempts, 4);
    }

    #[tokio::test]
    async fn other_bind_errors_are_reported_without_retry() {
        let mut attempts = 0;
        let result: io::Result<()> = bind_with_retry(
            || {
                attempts += 1;
                std::future::ready(Err(io::Error::from(io::ErrorKind::AddrInUse)))
            },
            Duration::from_millis(1),
            10,
        )
        .await;
        assert_eq!(
            result.expect_err("address conflict must fail").kind(),
            io::ErrorKind::AddrInUse
        );
        assert_eq!(attempts, 1);
    }
}
