//! `{"op":"egress_log"}`: complete lines from a named day file, bounded, from
//! the state directory and nowhere else.
mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{
    APPROVED_FILE, EGRESS_LOG_MAX_CHUNK, MAX_APPROVED, names_digest, read_log,
};
use hearth_host::rpc::handle_json;
use serde_json::Value;

const DAY1: &str = "egress-2026-11-03.jsonl";
const DAY2: &str = "egress-2026-11-04.jsonl";

fn write(tmp: &TempDir, name: &str, text: &str) {
    std::fs::write(tmp.0.join(name), text).unwrap();
}

#[test]
fn a_read_returns_complete_lines_with_their_offsets_and_leaves_a_partial_one() {
    let tmp = TempDir::new();
    write(&tmp, DAY1, "{\"a\":1}\n{\"b\":2}\n{\"parti");
    let log = read_log(&tmp.0, Some(DAY1), 0).unwrap();
    let got: Vec<_> = log
        .lines
        .iter()
        .map(|l| (l.offset, l.text.as_str()))
        .collect();
    assert_eq!(got, vec![(0, "{\"a\":1}"), (8, "{\"b\":2}")]);
    assert_eq!(log.next, 16, "the partial line stays for the next read");
    assert!(!log.more);

    write(&tmp, DAY1, "{\"a\":1}\n{\"b\":2}\n{\"partial\":3}\n");
    let log = read_log(&tmp.0, Some(DAY1), 16).unwrap();
    assert_eq!(log.lines[0].offset, 16);
    assert_eq!(log.lines[0].text, "{\"partial\":3}");
}

#[test]
fn identity_stays_the_same_as_a_file_grows_and_differs_when_it_is_recreated() {
    let tmp = TempDir::new();
    write(&tmp, DAY1, "{\"first\":1}\n");
    let young = read_log(&tmp.0, Some(DAY1), 0).unwrap().identity.unwrap();
    write(
        &tmp,
        DAY1,
        &format!("{{\"first\":1}}\n{}", "{\"more\":2}\n".repeat(1000)),
    );
    let grown = read_log(&tmp.0, Some(DAY1), 0).unwrap().identity.unwrap();
    assert_eq!(young, grown, "a growing file keeps its identity");
    write(&tmp, DAY1, "{\"other\":1}\n");
    let recreated = read_log(&tmp.0, Some(DAY1), 0).unwrap().identity.unwrap();
    assert_ne!(young, recreated);
}

#[test]
fn a_reply_is_bounded_and_says_there_is_more() {
    let tmp = TempDir::new();
    let line = format!("{{\"pad\":\"{}\"}}\n", "x".repeat(1000));
    write(&tmp, DAY1, &line.repeat(200));
    let log = read_log(&tmp.0, Some(DAY1), 0).unwrap();
    let carried: usize = log.lines.iter().map(|l| l.text.len() + 1).sum();
    assert!(carried <= EGRESS_LOG_MAX_CHUNK, "{carried}");
    assert!(log.more);
    assert_eq!(log.next, carried as u64);
    assert!(log.next_file.is_none(), "this file is not finished");
}

#[test]
fn the_end_of_a_day_names_the_next_file() {
    let tmp = TempDir::new();
    write(&tmp, DAY1, "{\"a\":1}\n");
    write(&tmp, DAY2, "{\"b\":2}\n");
    let first = read_log(&tmp.0, None, 0).unwrap();
    assert_eq!(first.file.as_deref(), Some(DAY1), "the oldest comes first");
    assert_eq!(first.next_file.as_deref(), Some(DAY2));
    assert!(first.more);
    let second = read_log(&tmp.0, Some(DAY2), 0).unwrap();
    assert!(second.next_file.is_none() && !second.more);
}

#[test]
fn a_partial_last_line_does_not_hold_a_finished_day() {
    let tmp = TempDir::new();
    write(&tmp, DAY1, "{\"a\":1}\n{\"cut by a cr");
    let today = read_log(&tmp.0, Some(DAY1), 0).unwrap();
    assert_eq!(today.next, 8);
    assert!(today.next_file.is_none(), "no newer day: it may still end");
    assert!(!today.more);

    write(&tmp, DAY2, "{\"b\":2}\n");
    let finished = read_log(&tmp.0, Some(DAY1), 8).unwrap();
    assert!(finished.lines.is_empty(), "the cut line is not returned");
    assert_eq!(finished.next_file.as_deref(), Some(DAY2));
    assert!(finished.more, "the reader moves on");
}

#[test]
fn a_line_longer_than_a_chunk_does_not_stop_the_log() {
    let tmp = TempDir::new();
    let long = "x".repeat(EGRESS_LOG_MAX_CHUNK + 10);
    write(&tmp, DAY1, &format!("{long}\n{{\"after\":1}}\n"));
    let first = read_log(&tmp.0, Some(DAY1), 0).unwrap();
    assert!(first.lines.is_empty());
    assert_eq!(first.next, EGRESS_LOG_MAX_CHUNK as u64, "it moved");
    assert!(first.more);
    let second = read_log(&tmp.0, Some(DAY1), first.next).unwrap();
    assert_eq!(second.lines.last().unwrap().text, "{\"after\":1}");
}

#[test]
fn a_request_cannot_name_anything_but_a_day_file_in_the_directory() {
    let tmp = TempDir::new();
    let state = tmp.0.join("state");
    std::fs::create_dir(&state).unwrap();
    std::fs::write(state.join(DAY1), "{\"a\":1}\n").unwrap();
    std::fs::write(tmp.0.join("secret"), "secret\n").unwrap();
    std::fs::write(state.join("notes.txt"), "notes\n").unwrap();
    std::os::unix::fs::symlink(tmp.0.join("secret"), state.join("egress-2026-11-05.jsonl"))
        .unwrap();
    for wanted in [
        "../secret",
        "notes.txt",
        "egress-2026-11-05.jsonl",
        "/etc/passwd",
    ] {
        let log = read_log(&state, Some(wanted), 0).unwrap();
        assert_eq!(
            log.file.as_deref(),
            Some(DAY1),
            "{wanted} falls back to the oldest day file"
        );
        assert_eq!(log.lines[0].text, "{\"a\":1}");
    }
}

#[test]
fn an_offset_past_the_end_starts_the_file_again() {
    let tmp = TempDir::new();
    write(&tmp, DAY1, "{\"a\":1}\n");
    let log = read_log(&tmp.0, Some(DAY1), 9_999).unwrap();
    assert_eq!(log.lines[0].offset, 0);
}

#[test]
fn the_rpc_reports_off_without_egress_and_names_each_slots_machine_with_it() {
    let tmp = TempDir::new();
    let off = host_with_image(&tmp);
    let reply: Value = serde_json::from_str(&handle_json(&off, r#"{"op":"egress_log"}"#)).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["enabled"], false);

    let tmp = TempDir::new();
    let state = tmp.0.join("egress");
    std::fs::create_dir(&state).unwrap();
    std::fs::write(state.join(DAY1), "{\"slot\":1}\n").unwrap();
    let host = host_with_image(&tmp).with_egress_log(&state);
    create(&host, "alpha");
    let reply: Value = serde_json::from_str(&handle_json(
        &host,
        &format!(r#"{{"op":"egress_log","file":"{DAY1}","from":0}}"#),
    ))
    .unwrap();
    let result = &reply["result"];
    assert_eq!(result["enabled"], true, "{reply}");
    assert_eq!(result["lines"][0]["text"], "{\"slot\":1}");
    let slot = host.show("alpha").unwrap().slot.get().to_string();
    assert_eq!(result["slots"][slot.as_str()], "alpha");
}

/// A host with a state directory, and its events socket's path.
fn opted_in(
    tmp: &TempDir,
    name: &str,
) -> (
    hearth_host::host::Host<hearth_host::sys::FakeSys>,
    std::path::PathBuf,
) {
    let state = tmp.0.join("egress");
    std::fs::create_dir_all(&state).unwrap();
    let events =
        std::path::PathBuf::from(format!("/tmp/hh-allow-{}-{name}.sock", std::process::id()));
    let _ = std::fs::remove_file(&events);
    (
        host_with_image(tmp)
            .with_egress(&events)
            .with_egress_log(&state),
        events,
    )
}

fn allow(host: &hearth_host::host::Host<hearth_host::sys::FakeSys>, names: &[&str]) -> Value {
    let request = serde_json::json!({"op": "egress_allow", "names": names}).to_string();
    serde_json::from_str(&handle_json(host, &request)).unwrap()
}

#[test]
fn approved_names_are_written_and_hearth_egress_is_told() {
    let tmp = TempDir::new();
    let (host, events) = opted_in(&tmp, "written");
    let listener = std::os::unix::net::UnixListener::bind(&events).unwrap();
    let reply = allow(&host, &["b.example.com", "a.example.com"]);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["enabled"], true);
    assert_eq!(reply["result"]["count"], 2);
    let written = std::fs::read_to_string(tmp.0.join("egress").join(APPROVED_FILE)).unwrap();
    assert_eq!(written, r#"{"names":["b.example.com","a.example.com"]}"#);
    let (mut told, _) = listener.accept().unwrap();
    let mut line = String::new();
    std::io::Read::read_to_string(&mut told, &mut line).unwrap();
    std::fs::remove_file(&events).ok();
    assert_eq!(line, "{\"reload\":true}\n");
}

#[test]
fn a_log_read_reports_the_digest_of_the_names_on_the_host() {
    let tmp = TempDir::new();
    let (host, _) = opted_in(&tmp, "digest");
    let read = |host: &hearth_host::host::Host<hearth_host::sys::FakeSys>| -> Value {
        let reply: Value =
            serde_json::from_str(&handle_json(host, r#"{"op":"egress_log"}"#)).unwrap();
        reply["result"]["allow_digest"].clone()
    };
    assert_eq!(read(&host), names_digest(&[]), "no file is no names");
    allow(&host, &["b.example.com", "a.example.com"]);
    let names = ["a.example.com".to_owned(), "b.example.com".to_owned()];
    assert_eq!(read(&host), names_digest(&names), "order does not matter");
    std::fs::write(tmp.0.join("egress").join(APPROVED_FILE), "garbled").unwrap();
    assert_eq!(
        read(&host),
        Value::Null,
        "the control plane will push again"
    );
}

#[test]
fn the_digest_is_the_one_the_control_plane_computes() {
    // The same vector is in hearth-control's tests; they have no shared crate.
    assert_eq!(
        names_digest(&["b.example.com".to_owned(), "a.example.com".to_owned()]),
        "5c62fcb445599f5fea7370ae9f2be19b421ada96381eb706c0a5b19d625bd172"
    );
}

#[test]
fn only_exact_host_names_can_be_approved() {
    let tmp = TempDir::new();
    let (host, _) = opted_in(&tmp, "exact");
    for bad in [
        "*.example.com",
        "example",
        "93.184.216.34",
        "UPPER.example.com",
        "exa mple.com",
        "-bad.example.com",
        "a..example.com",
        ".example.com",
        "example.com.",
        "https://example.com",
        "::1",
        "",
    ] {
        let reply = allow(&host, &["good.example.com", bad]);
        assert_eq!(reply["ok"], false, "{bad:?}: {reply}");
    }
    assert!(
        !tmp.0.join("egress").join(APPROVED_FILE).exists(),
        "a refused list writes nothing"
    );
    let many: Vec<String> = (0..=MAX_APPROVED)
        .map(|i| format!("n{i}.example.com"))
        .collect();
    let names: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(allow(&host, &names)["ok"], false);
}

#[test]
fn a_host_without_egress_writes_nothing() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let reply = allow(&host, &["a.example.com"]);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["enabled"], false);
}
