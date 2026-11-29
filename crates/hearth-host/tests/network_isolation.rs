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

#[test]
fn opted_in_egress_accepts_only_its_guest_to_its_host_and_keeps_forwarding_blocked() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp).with_egress(true);
    create(&host, "alpha");
    let machine = host.start("alpha").unwrap();
    let tap = machine.slot.tap();
    let policy = std::fs::read_to_string(
        host.layout()
            .root()
            .join("network")
            .join(format!("{tap}.nft")),
    )
    .unwrap();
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
    assert_eq!(policy.matches(" accept\n").count(), 4);
}
