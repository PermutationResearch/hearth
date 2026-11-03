//! `{"op":"egress_log"}`: complete lines from a named day file, bounded, from
//! the state directory and nowhere else.
mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{EGRESS_LOG_MAX_CHUNK, read_log};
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
