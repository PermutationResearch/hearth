#[allow(dead_code)]
mod common;

use serde_json::{Value, json};
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hearth-ssh-home-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invoke(args: &[&str], home: &Home, response: Value) -> std::process::Output {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = common::Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut stream = common::accept(&listener);
        let _request = common::read_request(&mut stream);
        common::respond(&mut stream, 200, response);
    });
    let mut command = config.command(args);
    let root = PathBuf::from(
        command
            .get_envs()
            .find(|(key, _)| *key == "XDG_CONFIG_HOME")
            .unwrap()
            .1
            .unwrap(),
    );
    let hearth = root.join("hearth");
    fs::write(hearth.join("id_ed25519"), "fixture key").unwrap();
    fs::write(hearth.join("id_ed25519.pub"), "ssh-ed25519 fixture").unwrap();
    command.env("HOME", &home.0);
    let output = common::Config::wait(command.spawn().unwrap());
    server.join().unwrap();
    output
}

#[test]
fn installing_ssh_config_refuses_invalid_utf8_without_replacing_it() {
    let home = Home::new();
    fs::create_dir_all(home.0.join(".ssh")).unwrap();
    let config = home.0.join(".ssh/config");
    fs::write(&config, [0xff, 0xfe]).unwrap();
    let output = invoke(
        &["config", "ssh", "--install"],
        &home,
        json!({"login":"alice"}),
    );
    assert!(!output.status.success());
    assert_eq!(fs::read(config).unwrap(), [0xff, 0xfe]);
}

#[test]
fn installing_ssh_config_creates_a_missing_file() {
    let home = Home::new();
    let output = invoke(
        &["config", "ssh", "--install"],
        &home,
        json!({"login":"alice"}),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        fs::read_to_string(home.0.join(".ssh/config"))
            .unwrap()
            .starts_with("Include ")
    );
}

#[test]
fn refreshing_a_certificate_refuses_invalid_known_hosts_without_replacing_it() {
    // The pin belongs to the isolated config directory; make it invalid before
    // the CLI starts, rather than touching the user's SSH files.
    let home = Home::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = common::Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut stream = common::accept(&listener);
        let _request = common::read_request(&mut stream);
        common::respond(
            &mut stream,
            200,
            json!({"certificate":"cert", "host_key":"ssh-ed25519 fixture"}),
        );
    });
    let mut command = config.command(&["cert", "dev.acme.hearth"]);
    let root = PathBuf::from(
        command
            .get_envs()
            .find(|(key, _)| *key == "XDG_CONFIG_HOME")
            .unwrap()
            .1
            .unwrap(),
    );
    let hearth = root.join("hearth");
    fs::write(hearth.join("id_ed25519"), "fixture key").unwrap();
    fs::write(hearth.join("id_ed25519.pub"), "ssh-ed25519 fixture").unwrap();
    let pins = hearth.join("known_hosts");
    fs::write(&pins, [0xff, 0xfe]).unwrap();
    command.env("HOME", &home.0);
    let output = common::Config::wait(command.spawn().unwrap());
    server.join().unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read(pins).unwrap(), [0xff, 0xfe]);
}
