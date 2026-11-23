//! Host-enforced, per-TAP IPv4/IPv6 isolation. Only this module's owned table
//! is replaced or removed; installation must succeed before a TAP comes up.

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::{Host, path_str, replace_file};
use crate::net::Slot;
use crate::sys::Sys;
use crate::{Error, Result, bail};

impl<S: Sys> Host<S> {
    pub(super) fn tap_up(&self, slot: Slot, image: &str) -> Result<()> {
        self.tap_down(slot)?;
        let tap = slot.tap();
        let mut args = vec!["tuntap", "add", "dev", &tap, "mode", "tap"];
        let owner = match &self.launch {
            crate::jail::LaunchMode::Jailed(config) => Some(config.identity(slot)?.0.to_string()),
            crate::jail::LaunchMode::UnsafeDirectDevelopment => None,
        };
        if let Some(owner) = &owner {
            args.extend(["user", owner]);
        }
        self.sh("ip", &args)?;
        let configured = (|| {
            self.install_tap_filter(slot)?;
            let addr = format!("{}/30", slot.host_ip());
            self.sh("ip", &["addr", "add", &addr, "dev", &tap])?;
            self.sh("ip", &["link", "set", "dev", &tap, "up"])?;
            Ok(())
        })();
        if configured.is_ok() {
            self.tell_egress_image(slot, image);
            self.tell_egress("up", slot);
        }
        if let Err(original) = configured {
            return Err(match self.tap_down(slot) {
                Ok(()) => original,
                Err(cleanup) => {
                    Error::msg(format!("{original}; network cleanup incomplete: {cleanup}"))
                }
            });
        }
        Ok(())
    }

    pub(super) fn tap_down(&self, slot: Slot) -> Result<()> {
        // Before the address goes, so the proxy closes its listeners first.
        self.tell_egress("down", slot);
        self.forget_egress_image(slot);
        let tap = slot.tap();
        let deleted = self.sys.run("ip", &["link", "del", &tap])?;
        if !deleted.success() {
            // Do not mistake permission errors for an already absent device.
            let listing = self.sh("ip", &["-j", "link", "show"])?;
            let links: Vec<serde_json::Value> = serde_json::from_str(&listing)
                .map_err(|err| Error::msg(format!("cannot verify TAP cleanup for {tap}: {err}")))?;
            if links
                .iter()
                .any(|link| link.get("ifname").and_then(|v| v.as_str()) == Some(&tap))
            {
                bail!(
                    "cannot remove TAP {tap}; isolation retained: {}",
                    deleted.stderr.trim()
                );
            }
        }
        // The TAP must be absent before its fail-closed filter can disappear.
        let table = table_name(slot);
        if self.owns_tap_table(&table)? {
            self.sh("nft", &["delete", "table", "inet", &table])?;
        }
        let policy = self.tap_policy_path(slot);
        match fs::remove_file(policy) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        Ok(())
    }

    pub(super) fn ensure_tap_absent(&self, slot: Slot) -> Result<()> {
        let listing = self.sh("ip", &["-j", "link", "show"])?;
        let links: Vec<serde_json::Value> = serde_json::from_str(&listing)?;
        let tap = slot.tap();
        if links
            .iter()
            .any(|link| link.get("ifname").and_then(|v| v.as_str()) == Some(tap.as_str()))
            || self.owns_tap_table(&table_name(slot))?
        {
            bail!("machine network is not quiescent: {tap}");
        }
        Ok(())
    }

    fn install_tap_filter(&self, slot: Slot) -> Result<()> {
        let table = table_name(slot);
        let existing = self.owns_tap_table(&table)?;
        let tap = slot.tap();
        let guest = slot.guest_ip();
        // The current single-host profile permits host-origin IPv4 SSH and
        // its replies. Guests have no supported IPv6 address; all TAP IPv6
        // ingress is denied. Remote control planes need a separately scoped
        // management-source allowlist before forwarding can be enabled.
        let mut policy = String::new();
        if existing {
            policy.push_str(&format!("delete table inet {table}\n"));
        }
        // With egress, the guest may open exactly three things, all to its own
        // host address on its own TAP: the proxy, and DNS over UDP and TCP.
        // Each rule names the TAP and both addresses, never the subnet, so no
        // guest reaches another machine's listeners (E-12).
        let host = slot.host_ip();
        let mut egress_rules = String::new();
        if self.egress.is_some() {
            for (protocol, port) in [("tcp", EGRESS_PROXY_PORT), ("udp", 53), ("tcp", 53)] {
                egress_rules.push_str(&format!(
                    "add rule inet {table} input iifname \"{tap}\" ip saddr {guest} ip daddr {host} {protocol} dport {port} accept\n"
                ));
            }
        }
        policy.push_str(&format!(
            "add table inet {table}\n\
add chain inet {table} input {{ type filter hook input priority -10; policy accept; }}\n\
add rule inet {table} input iifname \"{tap}\" ip saddr {guest} ct direction reply ct state established,related accept\n\
{egress_rules}add rule inet {table} input iifname \"{tap}\" drop\n\
add chain inet {table} forward {{ type filter hook forward priority -10; policy accept; }}\n\
add rule inet {table} forward iifname \"{tap}\" drop\n\
add rule inet {table} forward oifname \"{tap}\" drop\n"
        ));
        let path = self.tap_policy_path(slot);
        fs::create_dir_all(path.parent().unwrap())?;
        replace_file(&path, &policy, 0o600)?;
        // nft commits the complete batch atomically. Failed syntax, missing
        // nft or unsupported kernel features leave the new TAP down.
        self.sh("nft", &["-f", path_str(&path)?])?;
        Ok(())
    }

    fn owns_tap_table(&self, table: &str) -> Result<bool> {
        let listing = self.sh("nft", &["-j", "list", "tables"])?;
        let listing: serde_json::Value = serde_json::from_str(&listing)
            .map_err(|err| Error::msg(format!("cannot verify Hearth filter ownership: {err}")))?;
        let objects = listing
            .get("nftables")
            .and_then(|value| value.as_array())
            .ok_or_else(|| Error::msg("nft table inventory has no nftables array"))?;
        Ok(objects
            .iter()
            .filter_map(|value| value.get("table"))
            .any(|value| {
                value.get("family").and_then(|v| v.as_str()) == Some("inet")
                    && value.get("name").and_then(|v| v.as_str()) == Some(table)
            }))
    }

    fn tap_policy_path(&self, slot: Slot) -> std::path::PathBuf {
        self.layout
            .root()
            .join("network")
            .join(format!("{}.nft", slot.tap()))
    }
}

fn table_name(slot: Slot) -> String {
    format!("hearth_{}", slot.tap())
}

/// The port `hearth-egress` proxies on, on each machine's host address.
const EGRESS_PROXY_PORT: u16 = 3128;

impl<S: Sys> Host<S> {
    /// Tells `hearth-egress` that `slot` is `up` or `down`. Best effort by
    /// design: with no socket, or no process behind it, the machine simply has
    /// no proxy, which is what a host without egress already looks like; a
    /// machine never fails to start or stop because the proxy is absent.
    /// `/run/hearth/egress-image/<slot>`, beside the event socket: which image this
    /// slot runs, so `hearth-egress` can apply its class. Written before the slot
    /// is announced. Without it the machine gets the ordinary lists, which is the
    /// narrow side to fail on.
    fn egress_image_path(&self, slot: Slot) -> Option<std::path::PathBuf> {
        let events = self.egress.as_ref()?;
        Some(
            std::path::Path::new(events)
                .parent()?
                .join("egress-image")
                .join(slot.get().to_string()),
        )
    }

    fn tell_egress_image(&self, slot: Slot, image: &str) {
        let Some(path) = self.egress_image_path(slot) else {
            return;
        };
        let written = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&path, image));
        if let Err(err) = written {
            eprintln!(
                "hearth-host: cannot record slot {} image: {err}",
                slot.get()
            );
        }
    }

    fn forget_egress_image(&self, slot: Slot) {
        if let Some(path) = self.egress_image_path(slot) {
            let _ = fs::remove_file(path);
        }
    }

    fn tell_egress(&self, event: &str, slot: Slot) {
        self.send_egress_event(&format!("{{\"{event}\":{}}}\n", slot.get()));
    }

    /// One JSON line on `hearth-egress`'s unix socket.
    pub(super) fn send_egress_event(&self, line: &str) {
        let Some(events) = &self.egress else {
            return;
        };
        let sent = (|| -> std::io::Result<()> {
            let mut stream = UnixStream::connect(events)?;
            stream.set_write_timeout(Some(Duration::from_secs(1)))?;
            stream.write_all(line.as_bytes())
        })();
        if let Err(err) = sent
            && !matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            )
        {
            eprintln!(
                "hearth-host: cannot tell hearth-egress {}: {err}",
                line.trim()
            );
        }
    }
}
