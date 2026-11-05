use hearth_script_experiment::protocol::{ValidatedResponse, execute, validate_response};
use serde_json::{Value, json};

fn run(request: Value) -> Value {
    serde_json::from_slice(&execute(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

#[test]
fn accepts_a_consistent_parked_call_and_terminal_results() {
    let call = run(
        json!({"op":"start", "cell_id":7, "fuel":100, "source":"call search {\"q\":\"open\"}\nreturn"}),
    );
    match validate_response(call.clone(), 7).unwrap() {
        ValidatedResponse::Call {
            call: proposal,
            snapshot,
            ..
        } => {
            assert_eq!(proposal.name, "search");
            assert!(!snapshot.is_empty());
        }
        _ => panic!("expected a parked call"),
    }
    let done = run(
        json!({"op":"resume", "cell_id":7, "snapshot":call["snapshot"], "sha256":call["sha256"], "call_id":call["call"]["id"], "result":{"ok":true}}),
    );
    assert_eq!(
        validate_response(done, 7).unwrap(),
        ValidatedResponse::Done(json!({"ok":true}))
    );
    let exhausted = run(json!({"op":"start", "cell_id":7, "fuel":0, "source":"return null;"}));
    assert_eq!(
        validate_response(exhausted, 7).unwrap(),
        ValidatedResponse::FuelExhausted
    );
}

#[test]
fn rejects_a_proposal_that_disagrees_with_the_journalable_snapshot() {
    let call = run(
        json!({"op":"start", "cell_id":7, "fuel":100, "source":"call search {\"q\":\"open\"}\nreturn"}),
    );
    let mut wrong_call = call.clone();
    wrong_call["call"]["name"] = json!("archive");
    wrong_call["event"]["name"] = json!("archive");
    assert!(
        validate_response(wrong_call, 7).is_err(),
        "matching event is insufficient if the snapshot differs"
    );
    let mut wrong_event = call.clone();
    wrong_event["event"]["id"] = json!(2);
    assert!(validate_response(wrong_event, 7).is_err());
    let mut wrong_digest = call.clone();
    wrong_digest["sha256"] = json!("0".repeat(64));
    assert!(validate_response(wrong_digest, 7).is_err());
    let mut wrong_cell = call;
    wrong_cell["event"]["cell_id"] = json!(8);
    assert!(
        validate_response(wrong_cell, 8).is_err(),
        "the event cannot rebind a snapshot to another cell"
    );
}

#[test]
fn rejects_inconsistent_or_foreign_terminal_events() {
    let done = run(json!({"op":"start", "cell_id":7, "fuel":100, "source":"return true;"}));
    assert!(validate_response(done.clone(), 8).is_err());
    let mut wrong_result = done;
    wrong_result["result"] = json!(false);
    assert!(validate_response(wrong_result, 7).is_err());
    let mut fuel = run(json!({"op":"start", "cell_id":7, "fuel":0, "source":"return null;"}));
    fuel["event"]["cell_id"] = json!(8);
    assert!(validate_response(fuel, 7).is_err());
}
