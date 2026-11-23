//! The login dispatcher's proxy variables (docs/plans/guest-egress.md, PR 2b):
//! the snippet is run by a real Bash against files a guest might hold.

use std::process::Command;

use hearth_host::host::accounts::egress_env;

mod common;
use common::TempDir;

/// The variables the snippet would hand to `env -i`, one per line.
fn handed_over(contents: Option<&[u8]>, tmp: &TempDir) -> Vec<String> {
    let path = tmp.0.join("egress.env");
    if let Some(contents) = contents {
        std::fs::write(&path, contents).unwrap();
    }
    let script = format!(
        "{}for item in \"${{egress[@]}}\"; do printf '%s\\n' \"$item\"; done\n",
        egress_env(path.to_str().unwrap())
    );
    let output = Command::new("bash")
        .arg("-p")
        .arg("-c")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_machine_proxy_address_becomes_the_proxy_variables() {
    let tmp = TempDir::new();
    let proxy = "http://172.30.0.29:3128";
    assert_eq!(
        handed_over(Some(format!("{proxy}\n").as_bytes()), &tmp),
        vec![
            format!("http_proxy={proxy}"),
            format!("https_proxy={proxy}"),
            format!("HTTP_PROXY={proxy}"),
            format!("HTTPS_PROXY={proxy}"),
            "no_proxy=localhost,127.0.0.1".to_owned(),
            "NO_PROXY=localhost,127.0.0.1".to_owned(),
        ]
    );
}

#[test]
fn anything_but_a_machine_proxy_address_hands_over_nothing() {
    for contents in [
        &b"http://203.0.113.9:3128\n"[..],
        b"http://172.30.0.29:8080\n",
        b"https://172.30.0.29:3128\n",
        b"http://172.30.0.29:3128 LD_PRELOAD=/tmp/x.so\n",
        b"http://172.30.0.29:3128$(touch /tmp/hearth-pwned)\n",
        b"\n",
        b"",
    ] {
        let tmp = TempDir::new();
        assert!(
            handed_over(Some(contents), &tmp).is_empty(),
            "{:?}",
            String::from_utf8_lossy(contents)
        );
    }
}

#[test]
fn a_missing_file_or_a_link_hands_over_nothing() {
    let tmp = TempDir::new();
    assert!(handed_over(None, &tmp).is_empty(), "no file");
    let target = tmp.0.join("elsewhere");
    std::fs::write(&target, "http://172.30.0.29:3128\n").unwrap();
    std::os::unix::fs::symlink(&target, tmp.0.join("egress.env")).unwrap();
    assert!(handed_over(None, &tmp).is_empty(), "a symlink");
}

#[test]
fn the_guest_image_writes_the_file_the_dispatcher_reads_on_the_flag_the_host_sets() {
    let image =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/nixos/guest.nix");
    let guest = std::fs::read_to_string(image).unwrap();
    assert!(
        guest.contains(hearth_host::host::accounts::EGRESS_ENV),
        "guest.nix must write {}",
        hearth_host::host::accounts::EGRESS_ENV
    );
    assert!(
        guest.contains(&format!(
            "\" {} \"",
            hearth_host::firecracker::EGRESS_BOOT_ARG
        )),
        "guest.nix must act on {}",
        hearth_host::firecracker::EGRESS_BOOT_ARG
    );
}
