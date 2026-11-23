//! The proxy variables for a process this crate starts from an empty
//! environment (docs/plans/guest-egress.md). On a host that proxies its guests,
//! the image's `hearth-net` writes the machine's proxy address to [`EGRESS_ENV`]
//! at boot; hearth-host's login dispatcher reads the same file for commands
//! over SSH. Anything but exactly a machine's proxy address hands over nothing,
//! and the process runs with no proxy, as on a host without egress.

use std::path::Path;

/// Where a guest records its proxy when the host proxies its egress.
pub const EGRESS_ENV: &str = "/run/hearth/egress.env";

/// Whether `address` is exactly `http://172.30.<n>.<n>:3128`.
fn machine_proxy(address: &str) -> bool {
    let Some(middle) = address
        .strip_prefix("http://172.30.")
        .and_then(|rest| rest.strip_suffix(":3128"))
    else {
        return false;
    };
    let Some((third, fourth)) = middle.split_once('.') else {
        return false;
    };
    [third, fourth]
        .iter()
        .all(|octet| (1..=3).contains(&octet.len()) && octet.bytes().all(|b| b.is_ascii_digit()))
}

/// The variables for a file holding `contents`: from its first line only.
#[must_use]
pub fn proxy_env(contents: &str) -> Vec<(&'static str, String)> {
    let address = contents.lines().next().unwrap_or_default();
    if !machine_proxy(address) {
        return Vec::new();
    }
    let local = "localhost,127.0.0.1".to_owned();
    vec![
        ("http_proxy", address.to_owned()),
        ("https_proxy", address.to_owned()),
        ("HTTP_PROXY", address.to_owned()),
        ("HTTPS_PROXY", address.to_owned()),
        ("no_proxy", local.clone()),
        ("NO_PROXY", local),
    ]
}

/// [`proxy_env`] for the file at `path`, when it is a regular file and not a
/// link. No file, or one that cannot be read, is no proxy.
#[must_use]
pub fn read_proxy_env(path: &Path) -> Vec<(&'static str, String)> {
    let regular = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file());
    if !regular {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .map(|contents| proxy_env(&contents))
        .unwrap_or_default()
}
