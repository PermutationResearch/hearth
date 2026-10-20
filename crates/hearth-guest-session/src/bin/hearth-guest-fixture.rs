//! Disposable qualification payload; never a provider entrypoint.
#[cfg(target_os = "linux")]
#[path = "fixture/bridge.rs"]
mod fixture_bridge;
#[cfg(target_os = "linux")]
#[path = "fixture/acp.rs"]
mod synthetic_acp;
#[cfg(target_os = "linux")]
#[path = "fixture/http.rs"]
mod synthetic_http;
#[cfg(target_os = "linux")]
fn main() {
    use std::{
        io::{Read, Write},
        os::unix::fs::MetadataExt,
        process::Command,
        time::Duration,
    };
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--gateway-bridge") {
        if args.len() != 6 || args[2] != "--socket" || args[4] != "--target" {
            eprintln!("fixed fixture bridge arguments required");
            std::process::exit(1);
        }
        let result = tokio::runtime::Runtime::new().unwrap().block_on(async {
            let target = args[5].parse()?;
            fixture_bridge::run(std::path::Path::new(&args[3]), target).await
        });
        if let Err(error) = result {
            eprintln!("fixture gateway bridge: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--synthetic-acp") {
        if args.len() != 4 || args[2] != "--launch-credential" {
            eprintln!("synthetic ACP fixture: fixed credential arguments required");
            std::process::exit(1);
        }
        if let Err(error) = synthetic_acp::run(std::path::Path::new(&args[3])) {
            eprintln!("synthetic ACP fixture: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--gateway-http-probe") {
        if args.len() != 5 || args[3] != "--launch-credential" {
            eprintln!("fixed HTTP fixture arguments required");
            std::process::exit(1);
        }
        if let Err(error) = synthetic_http::run(&args[2], std::path::Path::new(&args[4])) {
            eprintln!("fixed HTTP fixture: {error}");
            std::process::exit(1);
        }
        return;
    }
    let i = args
        .iter()
        .position(|a| a == "--launch-credential")
        .expect("fixture credential flag");
    let document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&args[i + 1]).expect("protected launch credential"))
            .expect("launch JSON");
    let state_directory = document["stateDirectory"].as_str().unwrap();
    let state_leaf_absent = std::fs::symlink_metadata(state_directory)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    let state_parent = std::path::Path::new(state_directory).parent().unwrap();
    let state_metadata = std::fs::metadata(state_parent).unwrap();
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    let mounted = |path: &std::path::Path, mode: &str| {
        mountinfo.lines().any(|line| {
            let fields: Vec<_> = line.split_whitespace().take(6).collect();
            fields.len() == 6
                && fields[4] == path.to_str().unwrap()
                && fields[5].split(',').any(|value| value == mode)
        })
    };
    let bundle_path = std::path::Path::new(&args[i + 1])
        .parent()
        .unwrap()
        .join("bundle");
    let credential_read_only = std::fs::metadata(&args[i + 1]).unwrap().mode() & 0o222 == 0;
    let address = document["gateway"]["url"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap();
    let mut gateway = std::net::TcpStream::connect(address).expect("private loopback bridge");
    gateway
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    gateway
        .write_all(b"GET /fixture HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut reply = String::new();
    gateway.read_to_string(&mut reply).unwrap();
    let external_denied = std::net::TcpStream::connect_timeout(
        &"1.1.1.1:443".parse().unwrap(),
        Duration::from_millis(500),
    )
    .is_err();
    // Deliberately left running in its own session: the cleanup under test
    // must find and stop it, so this fixture never waits on it.
    #[allow(clippy::zombie_processes)]
    let descendant = Command::new("/usr/bin/setsid")
        .args(["/usr/bin/sleep", "120"])
        .spawn()
        .expect("fixed synthetic descendant");
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let number = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap()
    };
    let groups: Vec<u32> = status
        .lines()
        .find_map(|line| line.strip_prefix("Groups:"))
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    let cwd = std::fs::metadata(".").unwrap();
    let netns = std::fs::read_link("/proc/self/ns/net")
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let cgroup_readonly = std::fs::read_to_string("/proc/self/mountinfo")
        .unwrap()
        .lines()
        .filter(|line| line.contains(" - cgroup2 "))
        .any(|line| {
            line.split_whitespace()
                .nth(5)
                .is_some_and(|flags| flags.split(',').any(|flag| flag == "ro"))
        });
    println!(
        "{}",
        serde_json::json!({"uid":number("Uid:"),"gid":number("Gid:"),"groups":groups,"cwdDevice":cwd.dev(),"cwdInode":cwd.ino(),"descendantPid":descendant.id(),"externalDenied":external_denied,"gatewayOk":reply.ends_with("root-bridge-ok"),"netns":netns,"cgroupReadOnly":cgroup_readonly,"noNewPrivileges":number("NoNewPrivs:"),"credentialReadOnly":credential_read_only,
        "stateDirectory":state_directory,"stateLeafAbsent":state_leaf_absent,
        "stateParentDevice":state_metadata.dev(),"stateParentInode":state_metadata.ino(),
        "stateParentMounted":mounted(state_parent,"rw"),"bundleReadOnlyMount":mounted(&bundle_path,"ro"),
        "runtimeManifestSha256":document["runtimeAdmission"]["manifestSha256"]})
    );
    std::io::stdout().flush().unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    std::process::exit(1);
}
