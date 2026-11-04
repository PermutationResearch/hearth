//! The proxy variables a provider session starts with. Agent commands over SSH
//! get the same from hearth-host's login dispatcher.

use std::path::Path;

use hearth_guest_session::{EGRESS_ENV, proxy_env, read_proxy_env};

#[test]
fn a_machine_proxy_address_becomes_the_proxy_variables() {
    let proxy = "http://172.30.0.29:3128";
    let env = proxy_env(&format!("{proxy}\n"));
    let names: Vec<&str> = env.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        [
            "http_proxy",
            "https_proxy",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "no_proxy",
            "NO_PROXY"
        ]
    );
    assert!(env[..4].iter().all(|(_, value)| value == proxy));
    assert!(
        env[4..]
            .iter()
            .all(|(_, value)| value == "localhost,127.0.0.1")
    );
}

#[test]
fn anything_but_a_machine_proxy_address_hands_over_nothing() {
    for contents in [
        "http://203.0.113.9:3128\n",
        "http://172.30.0.29:8080\n",
        "https://172.30.0.29:3128\n",
        "http://172.30.0.29:3128 LD_PRELOAD=/tmp/x.so\n",
        "http://172.30.0.29:3128$(touch /tmp/x)\n",
        "http://172.30.0:3128\n",
        "http://172.30.0.1.2:3128\n",
        "http://172.30.1234.1:3128\n",
        "http://172.30..1:3128\n",
        "\n",
        "",
    ] {
        assert!(proxy_env(contents).is_empty(), "{contents:?}");
    }
}

#[test]
fn a_missing_file_or_a_link_hands_over_nothing() {
    let dir = std::env::temp_dir().join(format!("hearth-proxy-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("egress.env");
    assert!(read_proxy_env(&file).is_empty(), "no file");
    let target = dir.join("elsewhere");
    std::fs::write(&target, "http://172.30.0.29:3128\n").unwrap();
    std::os::unix::fs::symlink(&target, &file).unwrap();
    assert!(read_proxy_env(&file).is_empty(), "a link");
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, "http://172.30.0.29:3128\n").unwrap();
    assert_eq!(read_proxy_env(&file).len(), 6, "a regular file");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_guest_image_writes_the_file_this_reads() {
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/nixos/guest.nix");
    let guest = std::fs::read_to_string(image).unwrap();
    assert!(
        guest.contains(EGRESS_ENV),
        "guest.nix must write {EGRESS_ENV}"
    );
}
