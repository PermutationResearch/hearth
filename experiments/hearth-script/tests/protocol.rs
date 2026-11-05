use hearth_agent_tools::ToolPolicyDecision;
use hearth_agent_tools::code_mode::{CellAction, CellSession, RuntimeEvent};
use hearth_script_experiment::protocol::{MAX_REQUEST_BYTES, execute};
use serde_json::{Value, json};

fn allow(_: &str, _: &Value) -> ToolPolicyDecision {
    ToolPolicyDecision::allow("test", "allowed", "allowed")
}

fn request(input: Value) -> Value {
    serde_json::from_slice(&execute(&serde_json::to_vec(&input).unwrap()).unwrap()).unwrap()
}

#[test]
fn customer_can_find_a_matching_row_and_return_it() {
    let call = request(json!({"op":"start", "cell_id":21, "fuel":2000,
        "source":"const rows = await tools.search({}); for (const row of rows) { if (row.active === true) { return row; } } return null;"}));
    let response = request(
        json!({"op":"resume", "cell_id":21, "snapshot":call["snapshot"],
        "sha256":call["sha256"], "call_id":call["call"]["id"],
        "result":[{"active":false,"id":1},{"active":true,"id":2},{"active":true,"id":3}]}),
    );
    assert_eq!(response["status"], "done");
    assert_eq!(response["result"], json!({"active":true,"id":2}));
}

#[test]
fn conditional_else_selects_only_one_parked_tool_call() {
    for (condition, expected) in [(true, "yes"), (false, "no")] {
        let source = format!(
            "if ({condition}) {{ return await tools.lookup({{id:'yes'}}); }} else {{ return await tools.lookup({{id:'no'}}); }}"
        );
        let call = request(json!({"op":"start", "cell_id":22, "fuel":1000, "source":source}));
        assert_eq!(call["call"]["arguments"], json!([{"id":expected}]));
        let response = request(
            json!({"op":"resume", "cell_id":22, "snapshot":call["snapshot"],
            "sha256":call["sha256"], "call_id":call["call"]["id"], "result":expected}),
        );
        assert_eq!(response["status"], "done");
        assert_eq!(response["result"], expected);
    }
}

#[test]
fn loop_return_resumes_after_a_tool_call_and_skips_later_iterations() {
    let call = request(json!({"op":"start", "cell_id":18, "fuel":1000,
        "source":"for (const row of [1, 2]) { const value = await tools.lookup({id: row}); return value; } return 'empty';"}));
    assert_eq!(call["call"]["arguments"], json!([{"id":1}]));
    let done = request(
        json!({"op":"resume", "cell_id":18, "snapshot":call["snapshot"],
        "sha256":call["sha256"], "call_id":call["call"]["id"], "result":"first"}),
    );
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"], "first");
}

#[test]
fn loop_return_preserves_empty_and_nested_loop_control_flow() {
    for (source, expected) in [
        (
            "for (const row of []) { return row; } return 'empty';",
            json!("empty"),
        ),
        (
            "for (const row of [1]) { for (const inner of [2]) { return inner; } } return 'empty';",
            json!(2),
        ),
        (
            "for (const row of [1]) { for (const inner of []) { return inner; } return row; } return 'empty';",
            json!(1),
        ),
    ] {
        let done = request(json!({"op":"start", "cell_id":19, "fuel":1000, "source":source}));
        assert_eq!(done["status"], "done", "{source}");
        assert_eq!(done["result"], expected, "{source}");
    }
}

#[test]
fn statements_after_a_loop_return_are_rejected() {
    let input = json!({"op":"start", "cell_id":20, "fuel":1000,
        "source":"for (const row of [1]) { return row; await tools.lookup({id: row}); } return 0;"});
    assert!(execute(&serde_json::to_vec(&input).unwrap()).is_err());
}

#[test]
fn single_quoted_strings_preserve_values_across_tool_calls() {
    let call = request(json!({
        "op":"start", "cell_id":1, "fuel":100,
        "source":r#"const result = await tools.search({query: 'it\'s "open"'}); return result;"#
    }));
    assert_eq!(
        call["call"]["arguments"],
        json!([{"query":"it's \"open\""}])
    );
    let response = request(json!({
        "op":"resume", "cell_id":1, "snapshot":call["snapshot"],
        "sha256":call["sha256"], "call_id":call["call"]["id"], "result":"found"
    }));
    assert_eq!(response["result"], "found");
    let escaped = request(json!({"op":"start", "cell_id":2, "fuel":100,
        "source":r#"return 'line\n\u263A\\end';"#}));
    assert_eq!(escaped["result"], "line\n☺\\end");
}

#[test]
fn single_quoted_strings_reject_invalid_escapes_and_unterminated_literals() {
    for source in [
        r"return 'bad\q';",
        "return 'unterminated;",
        "return 'line\nbreak';",
    ] {
        let input = json!({"op":"start", "cell_id":1, "fuel":100, "source":source});
        assert!(
            execute(&serde_json::to_vec(&input).unwrap()).is_err(),
            "{source:?}"
        );
    }
}

#[test]
fn single_quoted_literals_work_as_filter_values_and_object_keys() {
    let result = request(json!({"op":"start", "cell_id":3, "fuel":100,
        "source":"return [{'status':'open'},{'status':'closed'}].filter(row => row.status === 'open');"}));
    assert_eq!(result["result"], json!([{"status":"open"}]));
}

#[test]
fn source_processing_consumes_fuel_before_execution() {
    let source = format!("{}return 1;", " ".repeat(1024));
    let low = request(json!({"op":"start", "cell_id":1, "fuel":3, "source":source}));
    assert_eq!(low["status"], "fuel_exhausted");
    let enough = request(json!({"op":"start", "cell_id":1, "fuel":10, "source":source}));
    assert_eq!(enough["status"], "done");
    assert_eq!(enough["result"], 1);
}

#[test]
fn exhausted_source_is_not_parsed_but_cell_identity_is_still_checked() {
    let source = format!("{}not valid", " ".repeat(1024));
    let exhausted = request(json!({"op":"start", "cell_id":1, "fuel":1, "source":source}));
    assert_eq!(exhausted["status"], "fuel_exhausted");
    let invalid = json!({"op":"start", "cell_id":0, "fuel":1, "source":source});
    assert_eq!(
        execute(&serde_json::to_vec(&invalid).unwrap()).unwrap_err(),
        "invalid or already bound cell identity"
    );
}

#[test]
fn customer_script_filters_search_results_and_returns_ten() {
    let proposed = request(json!({
        "op": "start", "cell_id": 16, "fuel": 2000,
        "source": "const result = await tools.search({query: \"open\"}); return result.structuredContent.issues.filter(issue => issue.active === true).slice(0, 10);"
    }));
    assert_eq!(proposed["call"]["name"], "search");
    let issues: Vec<_> = (0..30)
        .map(|id| json!({"id": id, "active": id % 2 == 0}))
        .collect();
    let expected: Vec<_> = issues
        .iter()
        .filter(|issue| issue["active"] == true)
        .take(10)
        .cloned()
        .collect();
    let response = request(json!({
        "op": "resume", "cell_id": 16, "snapshot": proposed["snapshot"],
        "sha256": proposed["sha256"], "call_id": proposed["call"]["id"],
        "result": {"structuredContent": {"issues": issues}}
    }));
    assert_eq!(response["status"], "done");
    assert_eq!(response["result"], json!(expected));
}

#[test]
fn filter_does_not_silently_skip_null_rows() {
    let input = json!({
        "op": "start", "cell_id": 17, "fuel": 100,
        "source": "return [null].filter(row => row.active === true);"
    });
    assert_eq!(
        execute(&serde_json::to_vec(&input).unwrap()).unwrap_err(),
        "cannot read a field of null"
    );
}

#[test]
fn resume_accepts_a_large_snapshot_and_large_tool_result_together() {
    let first = request(json!({
        "op":"start", "cell_id":19, "fuel":100_000,
        "source":"const keep = await tools.search({}); const value = await tools.lookup({}); return value;"
    }));
    let second = request(json!({
        "op":"resume", "cell_id":19, "snapshot":first["snapshot"],
        "sha256":first["sha256"], "call_id":first["call"]["id"],
        "result":"x".repeat(6 * 1024 * 1024)
    }));
    assert_eq!(second["call"]["name"], "lookup");
    let input = serde_json::to_vec(&json!({
        "op":"resume", "cell_id":19, "snapshot":second["snapshot"],
        "sha256":second["sha256"], "call_id":second["call"]["id"],
        "result":"y".repeat(5 * 1024 * 1024)
    }))
    .unwrap();
    assert!(input.len() > 12 * 1024 * 1024);
    let output: Value = serde_json::from_slice(&execute(&input).unwrap()).unwrap();
    assert_eq!(output["status"], "done");
    assert_eq!(output["result"].as_str().unwrap().len(), 5 * 1024 * 1024);
}

#[test]
fn oversized_runner_response_is_rejected() {
    let call = request(json!({
        "op":"start", "cell_id":20, "fuel":1_000_000,
        "source":"return await tools.search({});"
    }));
    let input = serde_json::to_vec(&json!({
        "op":"resume", "cell_id":20, "snapshot":call["snapshot"],
        "sha256":call["sha256"], "call_id":call["call"]["id"],
        "result":"y".repeat(17 * 1024 * 1024)
    }))
    .unwrap();
    assert!(input.len() < MAX_REQUEST_BYTES);
    assert_eq!(execute(&input).unwrap_err(), "response exceeds size limit");
}

#[test]
fn direct_return_of_large_tool_result_consumes_fuel() {
    let result = json!({"payload": "x".repeat(65_536)});
    for (fuel, expected) in [(100, "fuel_exhausted"), (500, "done")] {
        let call = request(json!({
            "op": "start", "cell_id": 15, "fuel": fuel,
            "source": "return await tools.search({});"
        }));
        let response = request(json!({
            "op": "resume", "cell_id": 15, "snapshot": call["snapshot"],
            "sha256": call["sha256"], "call_id": call["call"]["id"], "result": result
        }));
        assert_eq!(response["status"], expected, "fuel {fuel}");
        if expected == "done" {
            assert_eq!(response["result"], result);
        }
    }
}

#[test]
fn a_large_tool_result_cannot_be_copied_for_a_single_fuel_unit() {
    let call = request(json!({
        "op": "start", "cell_id": 15, "fuel": 100,
        "source": "const rows = await tools.search({}); for (const row of rows) { await tools.archive({data: row}); } return rows;"
    }));
    let response = request(json!({
        "op": "resume", "cell_id": 15, "snapshot": call["snapshot"],
        "sha256": call["sha256"], "call_id": call["call"]["id"],
        "result": [{"payload": "x".repeat(65_536)}]
    }));
    assert_eq!(response["status"], "fuel_exhausted");
}

#[test]
fn customer_script_can_archive_each_search_result_across_snapshots() {
    let mut response = request(json!({
        "op": "start", "cell_id": 9, "fuel": 3000,
        "source": "const issues = await tools.search({query: \"open\"});\nfor (const issue of issues) { await tools.archive({id: issue.id}); }\nreturn issues;"
    }));
    assert_eq!(response["call"]["name"], "search");
    let issues: Vec<_> = (1..=42).map(|id| json!({"id": id})).collect();
    let mut result = json!(issues);
    for id in 1..=42 {
        response = request(json!({
            "op": "resume", "cell_id": 9, "snapshot": response["snapshot"],
            "sha256": response["sha256"], "call_id": response["call"]["id"], "result": result
        }));
        assert_eq!(response["call"]["id"], id + 1);
        assert_eq!(response["call"]["name"], "archive");
        assert_eq!(response["call"]["arguments"], json!([{"id": id}]));
        result = json!({"ok": true});
    }
    response = request(json!({
        "op": "resume", "cell_id": 9, "snapshot": response["snapshot"],
        "sha256": response["sha256"], "call_id": response["call"]["id"], "result": result
    }));
    assert_eq!(response["status"], "done");
    assert_eq!(response["result"], json!(issues));
}

#[test]
fn identical_inputs_produce_identical_snapshots_through_a_loop() {
    let source = "const rows = await tools.search({}); for (const row of rows) { await tools.archive({id: row.id}); } return rows;";
    let start = json!({"op":"start", "cell_id":21, "fuel":500, "source":source});
    let mut left = request(start.clone());
    let mut right = request(start);
    for result in [
        json!([{"id":1},{"id":2}]),
        json!({"ok":true}),
        json!({"ok":true}),
    ] {
        assert_eq!(left["snapshot"], right["snapshot"]);
        assert_eq!(left["sha256"], right["sha256"]);
        assert_eq!(left["call"], right["call"]);
        let resume = |state: &Value| json!({"op":"resume", "cell_id":21, "snapshot":state["snapshot"], "sha256":state["sha256"], "call_id":state["call"]["id"], "result":result});
        left = request(resume(&left));
        right = request(resume(&right));
    }
    assert_eq!(left["status"], "done");
    assert_eq!(left["result"], right["result"]);
}

#[test]
fn loop_variable_shadowing_does_not_change_the_outer_binding() {
    let mut response = request(json!({
        "op": "start", "cell_id": 10, "fuel": 100,
        "source": "const item = {id: 99}; for (const item of [{id: 1}, {id: 2}]) { await tools.archive({id: item.id}); } return item;"
    }));
    for id in 1..=2 {
        assert_eq!(response["call"]["arguments"], json!([{"id": id}]));
        response = request(
            json!({"op": "resume", "cell_id": 10, "snapshot": response["snapshot"], "sha256": response["sha256"], "call_id": response["call"]["id"], "result": {}}),
        );
    }
    assert_eq!(response["result"], json!({"id": 99}));
}

#[test]
fn unsupported_javascript_is_rejected_instead_of_silently_changed() {
    for source in [
        "const x = [1]; x.push(2); return x;",
        "for (const x of [1]) { await tools.archive({id: x}); } return x;",
        "return await tools[missing]({});",
        "return {id: 1, id: 2};",
        "const x = 9; for (const item of [1]) { const x = x; await tools.archive({id: x}); } return x;",
        "const x = [1]; for (const x of x) { await tools.archive({id: x}); } return x;",
        "const x = 9; for (const item of [1]) { await tools.archive({id: x}); const x = 1; } return x;",
        "return [].filter(row => other.active === true);",
        "return [].filter(row => row.active == true);",
        "return [].filter(row => row.id === 1);",
        "return [].slice(1, 10);",
    ] {
        let input = json!({"op": "start", "cell_id": 11, "fuel": 100, "source": source});
        assert!(
            execute(&serde_json::to_vec(&input).unwrap()).is_err(),
            "accepted: {source}"
        );
    }
}

#[test]
fn a_host_can_pause_save_and_resume_the_script() {
    let proposed = request(
        json!({"op": "start", "cell_id": 7, "source": "call search {\"q\":\"open\"}\nfilter active true\ntake 1\nreturn", "fuel": 100}),
    );
    assert_eq!(proposed["status"], "call");
    assert_eq!(proposed["call"]["name"], "search");
    assert_eq!(proposed["call"]["arguments"], json!([{ "q": "open" }]));
    let mut session = CellSession::new(7);
    let event: RuntimeEvent = serde_json::from_value(proposed["event"].clone()).unwrap();
    let CellAction::DispatchNestedCall(call) = session.on_event(event, &allow).unwrap() else {
        panic!("an allowed proposal must dispatch");
    };
    assert_eq!(call.id(), proposed["call"]["id"].as_u64().unwrap());
    assert_eq!(call.name(), "search");
    assert_eq!(call.input(), &json!({"q":"open"}));
    let finished = request(
        json!({"op": "resume", "cell_id": 7, "snapshot": proposed["snapshot"], "sha256": proposed["sha256"], "call_id": proposed["call"]["id"], "result": [{"active": true, "id": 7}, {"active": false, "id": 8}]}),
    );
    assert_eq!(finished["status"], "done");
    assert_eq!(finished["result"], json!([{ "active": true, "id": 7 }]));
    let event: RuntimeEvent = serde_json::from_value(finished["event"].clone()).unwrap();
    assert!(matches!(
        session.on_event(event, &allow).unwrap(),
        CellAction::Completed { .. }
    ));
    assert!(session.on_eof().is_ok());
}

#[test]
fn mismatched_digest_or_call_id_cannot_resume() {
    let proposed = request(
        json!({"op": "start", "cell_id": 7, "source": "call search {}\nreturn", "fuel": 100}),
    );
    let bad_digest = json!({"op": "resume", "cell_id": 7, "snapshot": proposed["snapshot"], "sha256": "00".repeat(32), "call_id": proposed["call"]["id"], "result": []});
    let error = execute(&serde_json::to_vec(&bad_digest).unwrap()).unwrap_err();
    assert_eq!(error, "snapshot digest mismatch");
    let bad_call = json!({"op": "resume", "cell_id": 7, "snapshot": proposed["snapshot"], "sha256": proposed["sha256"], "call_id": 99, "result": []});
    let error = execute(&serde_json::to_vec(&bad_call).unwrap()).unwrap_err();
    assert_eq!(error, "result does not match pending call");
    let bad_cell = json!({"op": "resume", "cell_id": 8, "snapshot": proposed["snapshot"], "sha256": proposed["sha256"], "call_id": proposed["call"]["id"], "result": []});
    let error = execute(&serde_json::to_vec(&bad_cell).unwrap()).unwrap_err();
    assert_eq!(error, "snapshot cell identity mismatch");
}

#[test]
fn oversized_request_is_rejected_before_json_parsing() {
    let error = execute(&vec![b' '; MAX_REQUEST_BYTES + 1]).unwrap_err();
    assert_eq!(error, "request exceeds size limit");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn runner_refuses_platforms_without_qualified_limits() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hearth-script-experiment"))
        .arg("268435456")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("requires Linux address-space limits")
    );
    assert!(output.stdout.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_runner_round_trips_a_parked_call_across_processes() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    fn invoke(input: Value) -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hearth-script-experiment"))
            .arg("268435456")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&input).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
    let proposed = invoke(
        json!({"op":"start", "cell_id":7, "source":"call search {}\ntake 1\nreturn", "fuel":100}),
    );
    assert_eq!(proposed["status"], "call");
    let done = invoke(
        json!({"op":"resume", "cell_id":7, "snapshot":proposed["snapshot"], "sha256":proposed["sha256"], "call_id":proposed["call"]["id"], "result":[1,2]}),
    );
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"], json!([1]));
}
