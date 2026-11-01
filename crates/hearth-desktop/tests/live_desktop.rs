//! The driver against a real desktop: `Xvnc`, openbox, the accessibility
//! bus and GTK's widget factory. Ignored by default because it needs those
//! installed (tigervnc-standalone-server, openbox, at-spi2-core, dbus-x11,
//! gtk-3-examples); run it with `--ignored` where they are. Each test starts
//! its own session in its own state directory and stops it, even on failure.

use serde_json::Value;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::Command;

struct Desktop {
    home: PathBuf,
}

impl Desktop {
    fn start(name: &str) -> Desktop {
        let home =
            std::env::temp_dir().join(format!("hearth-desktop-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .unwrap();
        let d = Desktop { home };
        let started = d.ok(&["start", "--width", "1024", "--height", "768"]);
        assert!(
            started["display"].as_str().unwrap().starts_with(':'),
            "{started}"
        );
        let launched = d.ok(&[
            "launch",
            "--wait-app",
            "gtk3-widget-factory",
            "--",
            "gtk3-widget-factory",
        ]);
        assert!(launched["pid"].as_u64().is_some(), "{launched}");
        d
    }

    fn run(&self, args: &[&str]) -> (i32, Value) {
        let out = Command::new(env!("CARGO_BIN_EXE_hearth-desktop"))
            .args(args)
            .env("HEARTH_DESKTOP_HOME", &self.home)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let value: Value = serde_json::from_str(text.trim()).unwrap_or_else(|e| {
            panic!(
                "{args:?} printed no JSON ({e}): {text} {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), value)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, value) = self.run(args);
        assert_eq!(
            (code, &value["ok"]),
            (0, &Value::Bool(true)),
            "{args:?}: {value}"
        );
        value["data"].clone()
    }

    fn fails(&self, args: &[&str]) -> Value {
        let (code, value) = self.run(args);
        assert_eq!(
            (code, &value["ok"]),
            (1, &Value::Bool(false)),
            "{args:?}: {value}"
        );
        value["error"].clone()
    }

    /// The first match of `find`, as (reference, node).
    fn find(&self, name: &str) -> (String, Value) {
        let found = self.ok(&["find", name, "--app", "gtk3-widget-factory"]);
        let first = found["matches"][0].clone();
        assert!(first.is_object(), "nothing matches {name:?}: {found}");
        (first["ref"].as_str().unwrap().to_owned(), first)
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_hearth-desktop"))
            .arg("stop")
            .env("HEARTH_DESKTOP_HOME", &self.home)
            .output();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn node_named<'a>(tree: &'a Value, name: &str) -> Option<&'a Value> {
    if tree["name"] == name {
        return Some(tree);
    }
    tree["children"]
        .as_array()?
        .iter()
        .find_map(|c| node_named(c, name))
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn a_semantic_click_selects_a_radio_button_without_moving_the_pointer() {
    let d = Desktop::start("click");
    let (page2, node) = d.find("Page 2");
    assert_eq!(node["role"], "radio button", "{node}");
    let acted = d.ok(&["act", "click", &page2]);
    assert_eq!(acted["delivery"], "delivered", "{acted}");
    assert_eq!(acted["detail"]["via"], "action", "{acted}");
    let tree = d.ok(&["snapshot", "--app", "gtk3-widget-factory"])["tree"].clone();
    let states = node_named(&tree, "Page 2").unwrap()["states"].clone();
    assert!(
        states.as_array().unwrap().iter().any(|s| s == "checked"),
        "Page 2 after the click: {states}"
    );
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn a_reference_from_before_the_latest_snapshot_is_refused_and_safe_to_retry() {
    let d = Desktop::start("stale");
    let (old, _) = d.find("Page 2");
    d.ok(&["snapshot", "--app", "gtk3-widget-factory"]);
    let error = d.fails(&["act", "click", &old]);
    assert_eq!(error["code"], "STALE_REF", "{error}");
    assert_eq!(
        (error["delivery"].as_str(), error["retry"].as_str()),
        (Some("not_delivered"), Some("safe")),
        "{error}"
    );
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn set_value_writes_an_entry_and_reads_it_back() {
    let d = Desktop::start("entry");
    let found = d.ok(&["find", "text", "--app", "gtk3-widget-factory"]);
    let entry = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["role"] == "text"
                && m["states"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|x| x == "editable"))
        })
        .unwrap_or_else(|| panic!("no editable text field: {found}"))
        .clone();
    let reference = entry["ref"].as_str().unwrap();
    let acted = d.ok(&["act", "set-value", reference, "--text", "hello from hearth"]);
    assert_eq!(acted["delivery"], "verified", "{acted}");
    assert_eq!(d.ok(&["get", reference])["value"], "hello from hearth");
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn a_key_combination_that_closes_windows_is_refused_and_the_app_stays() {
    let d = Desktop::start("keys");
    let error = d.fails(&["press", "alt+f4"]);
    assert_eq!(
        (error["code"].as_str(), error["retry"].as_str()),
        (Some("POLICY_DENIED"), Some("safe")),
        "{error}"
    );
    let windows = d.ok(&["windows"]);
    assert!(
        windows
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["app"] == "gtk3-widget-factory"),
        "{windows}"
    );
    assert_eq!(d.ok(&["press", "Tab"])["delivery"], "delivered");
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn a_screenshot_is_a_png_of_the_whole_screen() {
    let d = Desktop::start("shot");
    let shot = d.ok(&["screenshot"]);
    assert_eq!(
        (shot["width"].as_u64(), shot["height"].as_u64()),
        (Some(1024), Some(768)),
        "{shot}"
    );
    let bytes = std::fs::read(shot["path"].as_str().unwrap()).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
#[ignore = "needs Xvnc, openbox, at-spi and gtk3-widget-factory"]
fn vnc_relays_the_desktops_own_vnc_greeting() {
    use std::io::Read;
    let d = Desktop::start("vnc");
    let mut relay = Command::new(env!("CARGO_BIN_EXE_hearth-desktop"))
        .arg("vnc")
        .env("HEARTH_DESKTOP_HOME", &d.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Read with a limit: a relay that delivers nothing must fail the test,
    // not hang it (io::copy's splice path did exactly that).
    let mut stdout = relay.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut greeting = [0u8; 12];
        let _ = tx.send(stdout.read_exact(&mut greeting).map(|_| greeting));
    });
    let greeting = rx.recv_timeout(std::time::Duration::from_secs(10));
    let _ = relay.kill();
    let _ = relay.wait();
    let greeting = greeting
        .expect("the relay delivered the desktop's first bytes within 10 s")
        .unwrap();
    assert_eq!(&greeting, b"RFB 003.008\n");
    drop(relay.stdin.take());
}

#[test]
fn vnc_without_a_desktop_says_so_on_stderr_and_nothing_on_stdout() {
    let home =
        std::env::temp_dir().join(format!("hearth-desktop-test-novnc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&home)
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hearth-desktop"))
        .arg("vnc")
        .env("HEARTH_DESKTOP_HOME", &home)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout carries only desktop bytes");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"]["code"], "NO_SESSION", "{error}");
}
