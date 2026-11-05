use hearth_script_experiment::{Instruction, Machine, Stop};
use serde_json::json;

#[test]
fn a_large_literal_exhausts_fuel_before_the_copy() {
    let mut machine = Machine::new(
        vec![
            Instruction::Push(json!("x".repeat(65_536))),
            Instruction::Return,
        ],
        10,
    );
    assert!(matches!(machine.run(), Ok(Stop::FuelExhausted)));
    let snapshot = machine.snapshot().unwrap();
    let mut restored = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
    assert!(matches!(restored.run(), Ok(Stop::FuelExhausted)));
}

#[test]
fn each_iteration_has_a_distinct_call_identity_after_restore() {
    let mut machine = Machine::new(
        vec![
            Instruction::Push(json!({"id": 7})),
            Instruction::Call {
                name: "archive".into(),
                arguments: 1,
            },
            Instruction::Jump(0),
        ],
        1000,
    );
    for expected in 1..=42 {
        let Stop::Call(call) = machine.run().unwrap() else {
            panic!("expected call {expected}")
        };
        assert_eq!(call.id, expected);
        assert_eq!(call.instruction, 1);
        let snapshot = machine.snapshot().unwrap();
        machine = Machine::restore(&snapshot.bytes, &snapshot.sha256).unwrap();
        if expected > 1 {
            assert_eq!(
                machine.resolve(expected - 1, json!({})),
                Err("result does not match pending call")
            );
        }
        machine.resolve(expected, json!({"ok": true})).unwrap();
    }
}
