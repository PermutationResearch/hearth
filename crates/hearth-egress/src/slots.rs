//! Which machines have listeners, and when that changes.
//!
//! `hearth-host` owns the TAP devices. After it brings one up it writes
//! `{"up":<slot>}` to this process's unix socket, and before it takes one
//! down it writes `{"down":<slot>}`. At start this process also reads the
//! host's addresses once (`ip -j -4 addr show`), so a restart finds every
//! running machine without any of them bouncing.

use std::io;
use std::net::{IpAddr, Ipv4Addr};

use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::net::UnixListener;

use crate::config::slot_of_ip;

/// Highest machine slot; `crates/hearth-host/src/net.rs` is the authority.
pub const MAX_SLOT: u16 = 16_383;

/// The longest event line read; a valid one is under 20 bytes.
const MAX_EVENT: u64 = 64;

/// A change to one machine's network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The slot's TAP is up with its host address: open its listeners.
    Up(u16),
    /// The slot's TAP is about to go: close them.
    Down(u16),
    /// The approved names changed: read them again.
    Reload,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Wire {
    #[serde(rename = "up")]
    Up(u16),
    #[serde(rename = "down")]
    Down(u16),
    #[serde(rename = "reload")]
    Reload(bool),
}

/// Reads one event line. `None` for anything that is not exactly
/// `{"up":N}` or `{"down":N}` with `N` a machine slot, or `{"reload":true}`.
#[must_use]
pub fn parse_event(line: &str) -> Option<Event> {
    let machine = |slot: u16| (1..=MAX_SLOT).contains(&slot);
    match serde_json::from_str::<Wire>(line.trim()).ok()? {
        Wire::Up(slot) => machine(slot).then_some(Event::Up(slot)),
        Wire::Down(slot) => machine(slot).then_some(Event::Down(slot)),
        Wire::Reload(true) => Some(Event::Reload),
        Wire::Reload(false) => None,
    }
}

/// The host-side address of `slot`: `.1` of its `/30` in `172.30.0.0/16`.
#[must_use]
pub fn host_ip(slot: u16) -> Ipv4Addr {
    Ipv4Addr::from(u32::from_be_bytes([172, 30, 0, 0]) + u32::from(slot) * 4 + 1)
}

#[derive(Deserialize)]
struct Link {
    #[serde(default)]
    addr_info: Vec<Address>,
}

#[derive(Deserialize)]
struct Address {
    local: Option<String>,
    prefixlen: Option<u8>,
}

/// The slots whose host address is configured, from `ip -j -4 addr show`.
///
/// An address counts only when it is exactly a slot's host address with a
/// `/30`, which is how `hearth-host` adds it. Anything unparseable yields
/// nothing: the events still arrive as machines start.
#[must_use]
pub fn slots_up(ip_json: &str) -> Vec<u16> {
    let Ok(links) = serde_json::from_str::<Vec<Link>>(ip_json) else {
        return Vec::new();
    };
    let mut slots: Vec<u16> = links
        .iter()
        .flat_map(|link| &link.addr_info)
        .filter(|address| address.prefixlen == Some(30))
        .filter_map(|address| address.local.as_deref()?.parse::<IpAddr>().ok())
        .filter_map(slot_of_ip)
        .filter(|slot| (1..=MAX_SLOT).contains(slot))
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// Accepts event connections until the listener fails, handing each valid
/// event to `apply`. One line per connection; anything else is ignored.
///
/// # Errors
/// Returns the `accept` error that ended the loop.
pub async fn serve_events(listener: UnixListener, apply: impl Fn(Event)) -> io::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let mut line = String::new();
        let read = tokio::time::timeout(
            crate::IO_TIMEOUT,
            stream.take(MAX_EVENT).read_to_string(&mut line),
        )
        .await;
        if !matches!(read, Ok(Ok(_))) {
            continue;
        }
        match parse_event(&line) {
            Some(event) => apply(event),
            None => eprintln!("hearth-egress: ignored an event line that is not up or down"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_exactly_up_or_down_of_a_machine_slot() {
        assert_eq!(parse_event("{\"up\":7}\n"), Some(Event::Up(7)));
        assert_eq!(parse_event("{\"down\":16383}"), Some(Event::Down(16_383)));
        assert_eq!(parse_event("{\"reload\":true}\n"), Some(Event::Reload));
        assert_eq!(parse_event("{\"reload\":false}"), None);
        for line in [
            "{\"up\":0}",
            "{\"up\":16384}",
            "{\"up\":-1}",
            "{\"up\":7,\"down\":7}",
            "{\"sideways\":7}",
            "{\"up\":\"7\"}",
            "up 7",
            "",
        ] {
            assert_eq!(parse_event(line), None, "{line:?}");
        }
    }

    #[test]
    fn a_slots_host_address_is_the_first_of_its_slash_thirty() {
        assert_eq!(host_ip(1), Ipv4Addr::new(172, 30, 0, 5));
        assert_eq!(host_ip(64), Ipv4Addr::new(172, 30, 1, 1));
        assert_eq!(host_ip(MAX_SLOT), Ipv4Addr::new(172, 30, 255, 253));
    }

    #[test]
    fn only_slot_host_addresses_with_a_slash_thirty_count() {
        let json = r#"[
          {"ifname":"lo","addr_info":[{"local":"127.0.0.1","prefixlen":8}]},
          {"ifname":"hth7","addr_info":[{"local":"172.30.0.29","prefixlen":30}]},
          {"ifname":"hth64","addr_info":[{"local":"172.30.1.1","prefixlen":30}]},
          {"ifname":"guest","addr_info":[{"local":"172.30.0.30","prefixlen":30}]},
          {"ifname":"zero","addr_info":[{"local":"172.30.0.1","prefixlen":30}]},
          {"ifname":"wide","addr_info":[{"local":"172.30.0.9","prefixlen":16}]},
          {"ifname":"eth0"}
        ]"#;
        assert_eq!(slots_up(json), vec![7, 64]);
        assert!(slots_up("not json").is_empty());
    }

    #[tokio::test]
    async fn each_connection_delivers_one_event() {
        let path = std::path::PathBuf::from(format!(
            "/tmp/hearth-egress-events-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).expect("bind");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&seen);
        let task = tokio::spawn(serve_events(listener, move |event| {
            recorded.lock().expect("events").push(event);
        }));
        for line in ["{\"up\":3}\n", "garbage\n", "{\"down\":3}\n"] {
            let mut stream = tokio::net::UnixStream::connect(&path)
                .await
                .expect("connect");
            tokio::io::AsyncWriteExt::write_all(&mut stream, line.as_bytes())
                .await
                .expect("write");
        }
        for _ in 0..200 {
            if seen.lock().expect("events").len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        task.abort();
        std::fs::remove_file(&path).ok();
        assert_eq!(
            *seen.lock().expect("events"),
            vec![Event::Up(3), Event::Down(3)]
        );
    }
}
