#![cfg(feature = "script-exec")]
use hearth_control::threads::script_journal::{
    cell_id, child_id, restore_journaled_child, validate_child_snapshot,
};
use hearth_script_experiment::{Machine, Stop, parse};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[test]
fn restored_snapshot_must_match_the_journaled_version() {
    let cell = cell_id(Uuid::from_u128(2), "parent");
    let mut machine = Machine::new(parse("call search {}\nreturn").unwrap(), 100);
    machine.bind_cell(cell).unwrap();
    let Stop::Call(call) = machine.run().unwrap() else {
        panic!("expected a parked call")
    };
    let snapshot = machine.snapshot().unwrap();
    assert_eq!(
        restore_journaled_child(&snapshot.bytes, &snapshot.sha256, 7, cell).unwrap(),
        call
    );
    assert!(restore_journaled_child(&snapshot.bytes, &snapshot.sha256, 6, cell).is_err());
    let mut legacy: serde_json::Value = serde_json::from_slice(&snapshot.bytes).unwrap();
    legacy["version"] = 6.into();
    let bytes = serde_json::to_vec(&legacy).unwrap();
    let digest = Sha256::digest(&bytes).into();
    assert_eq!(
        restore_journaled_child(&bytes, &digest, 6, cell).unwrap(),
        call
    );
    assert!(restore_journaled_child(&bytes, &digest, 7, cell).is_err());
}

#[test]
fn snapshot_must_match_the_parent_cell_and_pending_call() {
    let thread = Uuid::from_u128(1);
    let cell = cell_id(thread, "parent");
    let mut machine = Machine::new(parse("call search {\"q\":\"open\"}\nreturn").unwrap(), 100);
    machine.bind_cell(cell).unwrap();
    let Stop::Call(call) = machine.run().unwrap() else {
        panic!("expected a parked call")
    };
    let snapshot = machine.snapshot().unwrap();
    assert_eq!(
        validate_child_snapshot(&snapshot.bytes, &call, cell).unwrap(),
        snapshot.sha256
    );
    let mut different = call.clone();
    different.name = "archive".into();
    assert!(validate_child_snapshot(&snapshot.bytes, &different, cell).is_err());
    assert!(validate_child_snapshot(&snapshot.bytes, &call, cell_id(thread, "other")).is_err());
    let mut damaged = snapshot.bytes;
    damaged[0] = b'?';
    assert!(validate_child_snapshot(&damaged, &call, cell).is_err());
}

#[test]
fn identities_are_stable_scoped_and_fit_the_wire() {
    let thread = Uuid::from_u128(1);
    let a = cell_id(thread, "parent");
    assert_eq!(a, cell_id(thread, "parent"));
    assert_ne!(a, cell_id(thread, "other"));
    assert_ne!(a, cell_id(Uuid::from_u128(2), "parent"));
    assert!((1..=(1_u64 << 53) - 1).contains(&a));
    assert_eq!(child_id("parent", 1), child_id("parent", 1));
    assert_ne!(child_id("parent", 1), child_id("parent", 2));
    assert_ne!(child_id("parent", 1), child_id("other", 1));
    assert!(child_id(&"x".repeat(200), u64::MAX).len() <= 200);
}
