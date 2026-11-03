mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::StopOutcome;
use hearth_host::sys::{FakeSys, Sys};

fn tables(sys: &FakeSys) -> Vec<String> {
    let output = sys.run("nft", &["-j", "list", "tables"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    value["nftables"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry.get("table"))
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect()
}

fn taps(sys: &FakeSys) -> Vec<String> {
    let output = sys.run("ip", &["-j", "link", "show"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["ifname"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn refused_filter_installation_never_starts_an_unprotected_guest() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys()
        .fail_next("nft -f", "scripted policy installation denied", 1);
    assert!(
        host.start("alpha").is_err(),
        "filter failure must fail VM launch closed"
    );
    assert!(!host.show("alpha").unwrap().is_running());
    assert!(
        taps(host.sys()).is_empty(),
        "failed launch left an unprotected TAP"
    );
    assert!(tables(host.sys()).is_empty());
    assert!(host.start("alpha").is_err());
    host.reconcile_launch("alpha").unwrap();
    host.start("alpha")
        .expect("proven-quiescent failed setup must be retryable");
}

#[test]
fn unavailable_filter_inventory_prevents_launch() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().fail_next(
        "nft -j list tables",
        "nft unavailable or permission denied",
        1,
    );
    assert!(
        host.start("alpha").is_err(),
        "cannot assume isolation when nft cannot be inspected"
    );
    assert!(!host.show("alpha").unwrap().is_running());
    assert!(taps(host.sys()).is_empty());
}

#[test]
fn failed_tap_deletion_retains_isolation_and_cleanup_is_retryable() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let slot = host.start("alpha").unwrap().slot;
    host.sys().fail_next(
        &format!("ip link del {}", slot.tap()),
        "permission denied",
        1,
    );
    assert!(
        host.stop("alpha").is_err(),
        "cleanup uncertainty must not report a clean stop"
    );
    assert!(taps(host.sys()).contains(&slot.tap()));
    assert!(
        tables(host.sys()).contains(&format!("hearth_{}", slot.tap())),
        "a remaining TAP lost its filter"
    );
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::AlreadyStopped);
    assert!(taps(host.sys()).is_empty());
    assert!(tables(host.sys()).is_empty());
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::AlreadyStopped);
}

#[test]
fn failed_owned_filter_deletion_reports_uncertainty_and_can_recover() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let slot = host.start("alpha").unwrap().slot;
    host.sys().fail_next(
        &format!("nft delete table inet hearth_{}", slot.tap()),
        "scripted delete denial",
        1,
    );
    assert!(host.stop("alpha").is_err());
    assert!(
        taps(host.sys()).is_empty(),
        "interface must disappear before its filter"
    );
    assert!(!tables(host.sys()).is_empty());
    host.stop("alpha").unwrap();
    assert!(tables(host.sys()).is_empty());
}

#[test]
fn stopping_one_machine_preserves_the_other_machines_filter_and_liveness() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    create(&host, "beta");
    let alpha = host.start("alpha").unwrap();
    let beta = host.start("beta").unwrap();
    host.sys().set_guest_ignores_poweroff(true);
    host.stop("alpha").unwrap();
    assert!(host.show("beta").unwrap().is_running());
    assert!(!tables(host.sys()).contains(&format!("hearth_{}", alpha.slot.tap())));
    assert!(tables(host.sys()).contains(&format!("hearth_{}", beta.slot.tap())));
    assert!(taps(host.sys()).contains(&beta.slot.tap()));
}

#[test]
fn emitted_policy_limits_guest_input_to_ipv4_replies_and_denies_all_forwarding() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let machine = host.start("alpha").unwrap();
    let tap = machine.slot.tap();
    let table = format!("hearth_{tap}");
    let path = host
        .layout()
        .root()
        .join("network")
        .join(format!("{tap}.nft"));
    let policy = std::fs::read_to_string(path).unwrap();
    assert!(
        policy.contains(&format!("add table inet {table}")),
        "inet must cover IPv4 and IPv6"
    );
    assert!(
        policy.contains(&format!(
            "input iifname \"{tap}\" ip saddr {} ct direction reply ct state established,related accept",
            machine.slot.guest_ip()
        )),
        "host SSH replies must be source-bound and connection-tracked"
    );
    for rule in [
        format!("input iifname \"{tap}\" drop"),
        format!("forward iifname \"{tap}\" drop"),
        format!("forward oifname \"{tap}\" drop"),
    ] {
        assert!(policy.contains(&rule), "missing denial: {rule}");
    }
    assert!(
        !policy.contains("flush ruleset"),
        "Hearth must never flush the host firewall"
    );
    assert_eq!(
        policy.matches(" accept\n").count(),
        1,
        "only IPv4 replies are accepted by the TAP-specific rules"
    );
}

/// The policy file `start` wrote for `machine`'s TAP.
fn policy(host: &hearth_host::host::Host<FakeSys>, tap: &str) -> String {
    std::fs::read_to_string(
        host.layout()
            .root()
            .join("network")
            .join(format!("{tap}.nft")),
    )
    .unwrap()
}

/// A short socket path: macOS caps a unix socket path at 104 bytes.
fn events_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/hh-egress-{}-{name}.sock", std::process::id()))
}

#[test]
fn opted_in_egress_accepts_only_its_guest_to_its_host_and_keeps_forwarding_blocked() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp).with_egress(events_path("scoped"));
    create(&host, "alpha");
    let machine = host.start("alpha").unwrap();
    let tap = machine.slot.tap();
    let policy = policy(&host, &tap);
    let scope = format!(
        "input iifname \"{tap}\" ip saddr {} ip daddr {}",
        machine.slot.guest_ip(),
        machine.slot.host_ip()
    );
    for protocol in ["tcp dport 3128", "udp dport 53", "tcp dport 53"] {
        assert!(
            policy.contains(&format!("{scope} {protocol} accept")),
            "missing scoped {protocol}: {policy}"
        );
    }
    assert!(policy.contains(&format!("forward iifname \"{tap}\" drop")));
    assert!(policy.contains(&format!("forward oifname \"{tap}\" drop")));
    assert_eq!(
        policy.matches(" accept\n").count(),
        4,
        "replies plus the three egress services, nothing else: {policy}"
    );
    let boot = boot_args(&host);
    assert!(boot.ends_with(" hearth.egress=1"), "{boot}");
}

/// The kernel command line `start` wrote for machine `alpha`.
fn boot_args(host: &hearth_host::host::Host<FakeSys>) -> String {
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(host.layout().vm_config("alpha")).unwrap()).unwrap();
    config["boot-source"]["boot_args"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn without_egress_the_tap_accepts_replies_only() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let machine = host.start("alpha").unwrap();
    let policy = policy(&host, &machine.slot.tap());
    assert!(!policy.contains("dport"), "{policy}");
    assert_eq!(policy.matches(" accept\n").count(), 1, "{policy}");
    assert!(!boot_args(&host).contains("hearth.egress"));
}

#[test]
fn hearth_egress_is_told_when_a_slot_comes_up_and_goes_down() {
    let tmp = TempDir::new();
    let path = events_path("events");
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    // Collects what arrives within five seconds, so a missing event fails
    // the assertion below instead of hanging the test.
    let received = std::thread::spawn(move || {
        use std::io::Read;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut lines = Vec::new();
        while lines.len() < 3 && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut line = String::new();
                    stream.read_to_string(&mut line).unwrap();
                    lines.push(line);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(err) => panic!("accept: {err}"),
            }
        }
        lines
    });
    let host = host_with_image(&tmp).with_egress(&path);
    create(&host, "alpha");
    let machine = host.start("alpha").unwrap();
    host.stop("alpha").unwrap();
    let lines = received.join().unwrap();
    std::fs::remove_file(&path).ok();
    let slot = machine.slot.get();
    // `tap_up` clears any leftover TAP first, so a start is "down" then "up".
    assert_eq!(
        lines,
        vec![
            format!("{{\"down\":{slot}}}\n"),
            format!("{{\"up\":{slot}}}\n"),
            format!("{{\"down\":{slot}}}\n"),
        ]
    );
}

#[test]
fn a_machine_starts_and_stops_when_hearth_egress_is_not_running() {
    let tmp = TempDir::new();
    let path = events_path("absent");
    let _ = std::fs::remove_file(&path);
    let host = host_with_image(&tmp).with_egress(&path);
    create(&host, "alpha");
    host.start("alpha")
        .expect("no proxy is not a reason to refuse a start");
    host.stop("alpha").expect("nor to refuse a stop");
}
