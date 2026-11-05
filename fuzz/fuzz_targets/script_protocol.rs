#![no_main]
use hearth_script_experiment::{
    parse,
    protocol::{execute, validate_response},
    Machine,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if bytes.len() > 4096 {
        return;
    }
    if let Ok(source) = std::str::from_utf8(bytes) {
        // JSON's encoder provides an independent escaping oracle. Apostrophes
        // additionally need escaping when the same value is placed in single quotes.
        let json_string = serde_json::to_string(source).unwrap();
        let escaped = json_string[1..json_string.len() - 1].replace('\'', "\\'");
        let script = format!("return '{escaped}';");
        let input = serde_json::to_vec(&serde_json::json!({
            "op":"start", "cell_id":1, "fuel":100_000, "source":script
        }))
        .unwrap();
        let output = execute(&input).unwrap();
        let result: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(result["status"], "done");
        assert_eq!(result["result"], source);
        let fuel = u64::from(bytes.first().copied().unwrap_or(0) % 16);
        let request = serde_json::json!({"op":"start", "cell_id":1, "source":source, "fuel":fuel});
        let request = serde_json::to_vec(&request).unwrap();
        if let Ok(output) = execute(&request) {
            let response: serde_json::Value = serde_json::from_slice(&output).unwrap();
            if source.len().div_ceil(256) as u64 > fuel {
                assert_eq!(response["status"], "fuel_exhausted");
            }
            assert!(validate_response(response, 1).is_ok());
        } else {
            assert!(source.len().div_ceil(256) as u64 <= fuel);
        }
        if let Ok(program) = parse(source) {
            let mut first = Machine::new(program.clone(), 300);
            let mut second = Machine::new(program, 300);
            first.bind_cell(1).unwrap();
            second.bind_cell(1).unwrap();
            assert_eq!(first.run(), second.run());
            let first = first.snapshot();
            let second = second.snapshot();
            match (first, second) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.bytes, b.bytes);
                    assert_eq!(a.sha256, b.sha256);
                }
                (Err(a), Err(b)) => assert_eq!(a, b),
                _ => panic!("identical machines disagreed about snapshotting"),
            }
        }
    }
    if let Ok(output) = execute(bytes) {
        let input: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        let cell = input["cell_id"].as_u64().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert!(
            validate_response(response, cell).is_ok(),
            "runner response must validate against its request cell"
        );
    }
});
