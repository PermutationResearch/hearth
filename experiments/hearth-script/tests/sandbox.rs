#![cfg(all(target_os = "linux", feature = "sandbox-probe"))]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn isolated_process_cannot_open_files_or_create_sockets_or_execute_programs() {
    let output = Command::new(env!("CARGO_BIN_EXE_hearth-script-sandbox-probe"))
        .output()
        .expect("start sandbox probe");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("HEARTH_SANDBOX_PROBE_PASS"));
}

#[test]
fn runner_installs_a_new_filter_before_reading_input() {
    let parent_filters = filters(&std::fs::read_to_string("/proc/self/status").unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_hearth-script-experiment"))
        .arg("134217728")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start runner");
    let deadline = Instant::now() + Duration::from_secs(5);
    let installed = loop {
        let status = std::fs::read_to_string(format!("/proc/{}/status", child.id()));
        if status
            .as_deref()
            .is_ok_and(|status| filters(status) > parent_filters)
        {
            break true;
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    assert!(
        installed,
        "runner did not install a filter: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn filters(status: &str) -> u32 {
    status
        .lines()
        .find_map(|line| {
            line.strip_prefix("Seccomp_filters:")
                .and_then(|value| value.trim().parse().ok())
        })
        .expect("kernel reports seccomp filter count")
}
