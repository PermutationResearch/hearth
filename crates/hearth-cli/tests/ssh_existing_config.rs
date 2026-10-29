#[allow(dead_code)]
mod common;

use serde_json::json;
use std::{fs, net::TcpListener, path::PathBuf, thread};

#[test]
fn install_preserves_existing_config_when_it_cannot_be_decoded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = common::Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut stream = common::accept(&listener);
        common::read_request(&mut stream);
        common::respond(&mut stream, 200, json!({"login": "alice"}));
    });
    let mut command = config.command(&["config", "ssh", "--install"]);
    let root = PathBuf::from(
        command
            .get_envs()
            .find(|(k, _)| *k == "XDG_CONFIG_HOME")
            .unwrap()
            .1
            .unwrap(),
    );
    let hearth = root.join("hearth");
    fs::write(hearth.join("id_ed25519"), "fixture key").unwrap();
    fs::write(hearth.join("id_ed25519.pub"), "ssh-ed25519 fixture").unwrap();
    let home = root.join("test-home");
    let ssh = home.join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    let original = [0xff, 0xfe];
    fs::write(ssh.join("config"), original).unwrap();
    command.env("HOME", &home);
    let output = common::Config::wait(command.spawn().unwrap());
    server.join().unwrap();
    assert!(
        !output.status.success(),
        "invalid SSH config must prevent installation"
    );
    assert_eq!(
        fs::read(ssh.join("config")).unwrap(),
        original,
        "existing config must not be overwritten"
    );
}

#[test]
fn certificate_refresh_preserves_existing_host_keys_when_they_cannot_be_decoded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = common::Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut stream = common::accept(&listener);
        common::read_request(&mut stream);
        common::respond(
            &mut stream,
            200,
            json!({"certificate": "cert", "host_key": "ssh-ed25519 fixture"}),
        );
    });
    let mut command = config.command(&["cert", "dev.acme.hearth"]);
    let root = PathBuf::from(
        command
            .get_envs()
            .find(|(k, _)| *k == "XDG_CONFIG_HOME")
            .unwrap()
            .1
            .unwrap(),
    );
    let hearth = root.join("hearth");
    fs::write(hearth.join("id_ed25519"), "fixture key").unwrap();
    fs::write(hearth.join("id_ed25519.pub"), "ssh-ed25519 fixture").unwrap();
    let host_keys = hearth.join("known_hosts");
    let original = [0xff, 0xfe];
    fs::write(&host_keys, original).unwrap();
    let output = common::Config::wait(command.spawn().unwrap());
    server.join().unwrap();
    assert!(
        !output.status.success(),
        "invalid host keys must prevent pinning"
    );
    assert_eq!(
        fs::read(host_keys).unwrap(),
        original,
        "existing host keys must not be overwritten"
    );
}
