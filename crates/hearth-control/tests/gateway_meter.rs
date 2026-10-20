use hearth_agent_transport::ProviderUsage;
use hearth_control::gateway_meter::{Protocol, SseUsageObserver, decode_json};
use serde_json::{Value, json};
fn event(name: &str, value: Value) -> Vec<u8> {
    format!(
        "event: {name}\ndata: {}\n\n",
        serde_json::to_string(&value).unwrap()
    )
    .into_bytes()
}
fn terminal(status: &str, usage: Value) -> Vec<u8> {
    event(
        &format!("response.{status}"),
        json!({"type":format!("response.{status}"),"response":{"object":"response","status":status,"usage":usage}}),
    )
}
fn observe(protocol: Protocol, bytes: &[u8]) -> Option<ProviderUsage> {
    let mut meter = SseUsageObserver::new(protocol);
    meter.push(bytes);
    meter.finish()
}
fn usage(input: u64, output: u64) -> ProviderUsage {
    ProviderUsage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        ..ProviderUsage::default()
    }
}
fn start(input: Value) -> Vec<u8> {
    event(
        "message_start",
        json!({"type":"message_start","message":{"usage":{"input_tokens":input,"output_tokens":0}}}),
    )
}
fn delta(output: Value) -> Vec<u8> {
    event(
        "message_delta",
        json!({"type":"message_delta","usage":{"output_tokens":output}}),
    )
}
fn stop() -> Vec<u8> {
    event("message_stop", json!({"type":"message_stop"}))
}
#[test]
fn anthropic_split_utf8_crlf_comments_and_cumulative_usage_are_observed() {
    let mut wire = b": keepalive\n\n".to_vec();
    wire.extend(event("message_start",json!({"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}})));
    wire.extend(event(
        "content_block_delta",
        json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"hi 🌍"}}),
    ));
    wire.extend(delta(json!(2)));
    wire.extend(delta(json!(5)));
    wire.extend(stop());
    let wire = String::from_utf8(wire)
        .unwrap()
        .replace('\n', "\r\n")
        .into_bytes();
    let mut meter = SseUsageObserver::new(Protocol::Anthropic);
    for byte in &wire {
        meter.push(std::slice::from_ref(byte));
    }
    let mut expected = usage(10, 5);
    expected.cached_input_tokens = Some(3);
    expected.cache_creation_input_tokens = Some(2);
    assert_eq!(meter.finish(), Some(expected));
}
#[test]
fn responses_multidata_frames_and_done_keep_exact_usage() {
    let bytes=b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\r\ndata: \"response\":{\"object\":\"response\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":4,\"input_tokens_details\":{\"cached_tokens\":8}}}}\r\n\r\n: ping\r\n\r\ndata: [DONE]\r\n\r\n";
    let mut meter = SseUsageObserver::new(Protocol::Responses);
    for chunk in bytes.chunks(7) {
        meter.push(chunk);
    }
    let mut expected = usage(12, 4);
    expected.cached_input_tokens = Some(8);
    assert_eq!(meter.finish(), Some(expected));
}
#[test]
fn responses_failed_incomplete_and_null_terminal_usage_stay_explicit() {
    for status in ["failed", "incomplete"] {
        assert_eq!(
            observe(
                Protocol::Responses,
                &terminal(status, json!({"input_tokens":7,"output_tokens":2}))
            ),
            Some(usage(7, 2))
        );
        assert_eq!(
            observe(Protocol::Responses, &terminal(status, Value::Null)),
            None
        );
    }
}
#[test]
fn nonstream_terminal_json_decodes_both_protocols_without_inferred_cache() {
    let anthropic = json!({"type":"message","stop_reason":"end_turn","usage":{"input_tokens":11,"output_tokens":3}});
    let responses = json!({"object":"response","status":"completed","usage":{"input_tokens":11,"output_tokens":3}});
    for (protocol, body) in [
        (Protocol::Anthropic, anthropic),
        (Protocol::Responses, responses),
    ] {
        assert_eq!(
            decode_json(protocol, &serde_json::to_vec(&body).unwrap()),
            Some(usage(11, 3))
        );
    }
    assert_eq!(decode_json(Protocol::Anthropic,br#"{"type":"message","stop_reason":null,"usage":{"input_tokens":1,"output_tokens":1}}"#),None);
    assert_eq!(decode_json(Protocol::Responses,br#"{"object":"response","status":"in_progress","usage":{"input_tokens":1,"output_tokens":1}}"#),None);
}
#[test]
fn invalid_required_or_optional_counters_never_become_refund_evidence() {
    for invalid in [
        json!({"input_tokens":-1,"output_tokens":1}),
        json!({"input_tokens":1.5,"output_tokens":1}),
        json!({"input_tokens":null,"output_tokens":1}),
        json!({"input_tokens":1}),
        json!({"input_tokens":9223372036854775808u64,"output_tokens":0}),
        json!({"input_tokens":1,"output_tokens":1,"input_tokens_details":{"cached_tokens":2}}),
        json!({"input_tokens":1,"output_tokens":1,"input_tokens_details":{"cached_tokens":null}}),
        json!({"input_tokens":1,"output_tokens":1,"total_tokens":99}),
    ] {
        assert_eq!(
            observe(Protocol::Responses, &terminal("completed", invalid)),
            None
        );
    }
    for invalid in [json!(-1), json!(1.5), Value::Null] {
        let mut wire = event(
            "message_start",
            json!({"type":"message_start","message":{"usage":{"input_tokens":1,"cache_read_input_tokens":invalid}}}),
        );
        wire.extend(delta(json!(1)));
        wire.extend(stop());
        assert_eq!(observe(Protocol::Anthropic, &wire), None);
    }
}
#[test]
fn partial_missing_and_truncated_terminals_remain_unknown() {
    let mut partial = start(json!(3));
    partial.extend(delta(json!(2)));
    assert_eq!(observe(Protocol::Anthropic, &partial), None);
    let mut no_delta = start(json!(3));
    no_delta.extend(stop());
    assert_eq!(observe(Protocol::Anthropic, &no_delta), None);
    let mut truncated = terminal("completed", json!({"input_tokens":3,"output_tokens":2}));
    truncated.pop();
    assert_eq!(observe(Protocol::Responses, &truncated), None);
    let mut trailing = terminal("completed", json!({"input_tokens":3,"output_tokens":2}));
    trailing.extend_from_slice(b"data: {");
    assert_eq!(observe(Protocol::Responses, &trailing), None);
    assert_eq!(observe(Protocol::Responses, b"data: [DONE]\n\n"), None);
}
#[test]
fn duplicate_or_contradictory_terminal_data_fails_closed() {
    let mismatched_type = event(
        "response.failed",
        json!({"type":"response.completed","response":{"object":"response","status":"completed","usage":{"input_tokens":3,"output_tokens":2}}}),
    );
    assert_eq!(observe(Protocol::Responses, &mismatched_type), None);
    let mismatched_status = event(
        "response.completed",
        json!({"type":"response.completed","response":{"object":"response","status":"failed","usage":{"input_tokens":3,"output_tokens":2}}}),
    );
    assert_eq!(observe(Protocol::Responses, &mismatched_status), None);
    let once = terminal("completed", json!({"input_tokens":3,"output_tokens":2}));
    for next in [
        once.clone(),
        terminal("failed", Value::Null),
        event(
            "response.failed",
            json!({"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":2}}}),
        ),
    ] {
        let mut bytes = once.clone();
        bytes.extend(next);
        assert_eq!(observe(Protocol::Responses, &bytes), None);
    }
    let mut duplicate_done = once.clone();
    duplicate_done.extend_from_slice(b"data: [DONE]\n\ndata: [DONE]\n\n");
    assert_eq!(observe(Protocol::Responses, &duplicate_done), None);
    let mut a = start(json!(3));
    a.extend(delta(json!(2)));
    a.extend(stop());
    a.extend(stop());
    assert_eq!(observe(Protocol::Anthropic, &a), None);
}
#[test]
fn checked_totals_and_decreasing_cumulative_values_are_unknown() {
    let max = i64::MAX as u64;
    assert_eq!(
        observe(
            Protocol::Responses,
            &terminal("completed", json!({"input_tokens":max,"output_tokens":1}))
        ),
        None
    );
    let mut a = event(
        "message_start",
        json!({"type":"message_start","message":{"usage":{"input_tokens":max,"cache_read_input_tokens":1}}}),
    );
    a.extend(delta(json!(0)));
    a.extend(stop());
    assert_eq!(observe(Protocol::Anthropic, &a), None);
    let mut backwards = start(json!(3));
    backwards.extend(delta(json!(5)));
    backwards.extend(delta(json!(2)));
    backwards.extend(stop());
    assert_eq!(observe(Protocol::Anthropic, &backwards), None);
}
#[test]
fn local_parser_cap_does_not_limit_forwarded_stream_length_and_malformed_is_unknown() {
    let mut many = b": keepalive\n\n".repeat(6000);
    many.extend(terminal(
        "completed",
        json!({"input_tokens":1,"output_tokens":0}),
    ));
    assert_eq!(observe(Protocol::Responses, &many), Some(usage(1, 0)));
    let mut oversized = b"data: ".to_vec();
    oversized.extend(vec![b'x'; 65537]);
    assert_eq!(observe(Protocol::Responses, &oversized), None);
    let mut oversized_comment = b":".to_vec();
    oversized_comment.extend(vec![b'x'; 65537]);
    oversized_comment.extend_from_slice(b"\n\n");
    oversized_comment.extend(terminal(
        "completed",
        json!({"input_tokens":1,"output_tokens":0}),
    ));
    assert_eq!(observe(Protocol::Responses, &oversized_comment), None);
    let duplicate_counter = b"data: {\"type\":\"response.completed\",\"response\":{\"object\":\"response\",\"status\":\"completed\",\"usage\":{\"input_tokens\":9,\"input_tokens\":1,\"output_tokens\":0}}}\n\n";
    assert_eq!(observe(Protocol::Responses, duplicate_counter), None);
    assert_eq!(observe(Protocol::Responses, b"data: not-json\n\n"), None);
    let body = json!({"object":"response","status":"completed","usage":{"input_tokens":1,"output_tokens":0},"padding":"x".repeat(65537)});
    assert_eq!(
        decode_json(Protocol::Responses, &serde_json::to_vec(&body).unwrap()),
        None
    );
}
