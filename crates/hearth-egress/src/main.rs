//! The `hearth-egress` binary: one proxy listener and one resolver per machine.
//!
//! This is what the root-owned systemd unit runs. It reads
//! `/etc/hearth/egress.toml` (or `--config`), binds every listener (the proxy
//! port named in the file, and UDP and TCP port 53 on the same address), and
//! stays up until the unit stops it. A host without that file has no reason to run
//! this unit at all: no file means no listener and no rule.

use std::process::ExitCode;
use std::sync::Arc;

use hearth_egress::config::{Config, DNS_PORT, slot_of};
use hearth_egress::dns::Forwarder;
use hearth_egress::guard::SystemResolver;
use hearth_egress::ledger::Ledger;
use hearth_egress::limits::Limits;
use hearth_egress::proxy::Proxy;

const DEFAULT_CONFIG: &str = "/etc/hearth/egress.toml";
const BIND_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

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
    let allowlist = config.egress.allowlist()?;
    let ledger = Ledger::open(&config.egress.state_dir)?;
    let resolv_conf = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let upstream = config.egress.upstream(&resolv_conf)?;
    println!(
        "hearth-egress: {} allowlist entries, {} listeners, resolver {upstream}, log {}",
        allowlist.len(),
        config.egress.listeners.len(),
        ledger.dir().display()
    );

    let mut tasks = tokio::task::JoinSet::new();
    for address in &config.egress.listeners {
        let slot = slot_of(*address).ok_or_else(|| {
            format!("{address} is not a machine's host-side address, so its log rows could not be attributed")
        })?;
        // One budget per machine, shared by its proxy and its resolver.
        let limits = Arc::new(
            Limits::new(config.egress.max_tunnels, config.egress.bytes_per_minute)
                .with_queries_per_minute(config.egress.dns_per_minute),
        );
        let proxy = Arc::new(Proxy::new(
            allowlist.clone(),
            SystemResolver,
            ledger.clone(),
            Arc::clone(&limits),
            path,
        ));
        let forwarder = Arc::new(Forwarder::new(upstream, ledger.clone(), limits));
        let dns = std::net::SocketAddr::new(address.ip(), DNS_PORT);
        let udp_forwarder = Arc::clone(&forwarder);
        tasks.spawn(async move {
            let socket =
                bind_with_retry(|| tokio::net::UdpSocket::bind(dns), BIND_RETRY_DELAY).await?;
            println!("hearth-egress: resolving on udp {dns} for slot {slot}");
            udp_forwarder.serve_udp(socket, slot).await
        });
        tasks.spawn(async move {
            let listener =
                bind_with_retry(|| tokio::net::TcpListener::bind(dns), BIND_RETRY_DELAY).await?;
            println!("hearth-egress: resolving on tcp {dns} for slot {slot}");
            forwarder.serve_tcp(listener, slot).await
        });
        let address = *address;
        tasks.spawn(async move {
            let listener =
                bind_with_retry(|| tokio::net::TcpListener::bind(address), BIND_RETRY_DELAY)
                    .await?;
            println!("hearth-egress: listening on {address} for slot {slot}");
            proxy.serve(listener, slot).await
        });
    }

    tokio::select! {
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            Ok(())
        }
        finished = tasks.join_next() => {
            match finished {
                Some(Ok(Ok(()))) => Err("a listener stopped without an error".into()),
                Some(Ok(Err(err))) => Err(format!("a listener failed: {err}").into()),
                Some(Err(err)) => Err(format!("a listener panicked: {err}").into()),
                None => Err("no listener was started".into()),
            }
        }
    }
}

async fn bind_with_retry<T, F, Fut>(mut bind: F, delay: std::time::Duration) -> std::io::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<T>>,
{
    loop {
        match bind().await {
            Err(err) if err.kind() == std::io::ErrorKind::AddrNotAvailable => {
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
        )
        .await;
        assert_eq!(result.expect("listener should recover"), 42);
        assert_eq!(attempts, 3);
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
        )
        .await;
        assert_eq!(
            result.expect_err("address conflict must fail").kind(),
            io::ErrorKind::AddrInUse
        );
        assert_eq!(attempts, 1);
    }
}
