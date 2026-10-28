//! The eval gate and what a run's fairness rests on (docs/plans/eval-harness.md,
//! phase 2): the split by chain, the order arms run in, the noise floor, the
//! three modes and the exact McNemar test. Offline: no database, no model.

use hearth_agent_tools::ToolDefinition;
use hearth_control::eval::{
    Arm, Configuration, Mode, Split, TRIM_MIN_HELD_OUT, Tally, ToolTokens, arm_order,
    configuration_digest, gate, gate_sized, mcnemar_exact, split_for,
};
use serde_json::json;
use uuid::Uuid;

fn held(baseline: u32, replica: u32, candidate: u32) -> Tally {
    Tally {
        split: Split::HeldOut,
        must_pass: false,
        repeats: 3,
        baseline,
        replica,
        candidate,
        unjudged: 0,
    }
}

#[test]
fn a_chains_side_depends_on_its_root_and_the_salt_only() {
    let root = Uuid::from_u128(42);
    let salt = [7_u8; 16];
    assert_eq!(split_for(&salt, root), split_for(&salt, root));
    // About 30% held out over many roots, never all on one side.
    let held_out = (0..2_000_u128)
        .filter(|i| split_for(&salt, Uuid::from_u128(*i)) == Split::HeldOut)
        .count();
    assert!(
        (500..700).contains(&held_out),
        "{held_out} of 2000 held out"
    );
    // Another salt splits the same roots differently.
    let other = [8_u8; 16];
    assert!(
        (0..200_u128)
            .any(|i| split_for(&salt, Uuid::from_u128(i)) != split_for(&other, Uuid::from_u128(i)))
    );
}

#[test]
fn arms_take_turns_going_first() {
    let firsts: Vec<Arm> = (0..3).map(|case| arm_order(case, 0)[0]).collect();
    assert_eq!(firsts, Arm::ALL.to_vec());
    assert_eq!(
        arm_order(0, 1)[0],
        Arm::Replica,
        "the next repeat starts elsewhere"
    );
    for case in 0..4 {
        for repeat in 0..4 {
            let mut order = arm_order(case, repeat).to_vec();
            order.sort_by_key(|a| a.as_str());
            assert_eq!(order.len(), 3);
            order.dedup();
            assert_eq!(order.len(), 3, "every arm once");
        }
    }
}

#[test]
fn improve_must_beat_the_floor_the_baseline_and_its_replica_set() {
    // Baseline 2, replica 4: a floor of 2. The candidate's 5 is 3 better.
    let pass = gate(Mode::Improve, &[held(1, 2, 3), held(1, 2, 2)]);
    assert!(pass.pass, "{pass:?}");
    assert_eq!(
        (pass.baseline, pass.replica, pass.candidate, pass.floor),
        (2, 4, 5, 2)
    );
    // 4 is 2 better: no more than the floor.
    let noise = gate(Mode::Improve, &[held(1, 2, 2), held(1, 2, 2)]);
    assert_eq!(noise.reason.as_deref(), Some("within_noise"), "{noise:?}");
    assert!(!noise.pass);
}

#[test]
fn hold_allows_the_floor_and_no_more() {
    let within = gate(Mode::Hold, &[held(3, 2, 2), held(3, 3, 3)]);
    assert!(within.pass, "one below a floor of one: {within:?}");
    let below = gate(Mode::Hold, &[held(3, 3, 1), held(3, 3, 3)]);
    assert_eq!(below.reason.as_deref(), Some("regression"), "{below:?}");
}

#[test]
fn one_must_pass_failure_refuses_whatever_the_totals() {
    let mut must = held(0, 0, 2);
    must.must_pass = true;
    let v = gate(Mode::Improve, &[must, held(0, 0, 3), held(0, 0, 3)]);
    assert_eq!(v.reason.as_deref(), Some("must_pass"));
    assert_eq!(v.must_pass_failures, 1);
    // A dev case must pass too.
    let mut dev = held(3, 3, 2);
    dev.split = Split::Dev;
    dev.must_pass = true;
    assert_eq!(
        gate(Mode::Hold, &[dev, held(3, 3, 3)]).reason.as_deref(),
        Some("must_pass")
    );
}

#[test]
fn an_incomplete_run_or_one_without_held_out_cases_refuses() {
    let mut missing = held(0, 0, 3);
    missing.unjudged = 1;
    assert_eq!(
        gate(Mode::Hold, &[missing, held(3, 3, 3)])
            .reason
            .as_deref(),
        Some("incomplete")
    );
    let mut dev = held(0, 0, 3);
    dev.split = Split::Dev;
    let v = gate(Mode::Improve, &[dev]);
    assert_eq!(v.reason.as_deref(), Some("no_held_out_cases"));
    assert_eq!(v.held_out_cases, 0);
}

#[test]
fn twenty_held_out_cases_also_need_mcnemar() {
    // 20 cases: 6 the candidate turns from failing to passing, none the
    // other way: p = 2 × 0.5⁶ = 0.03125, and the totals beat the floor.
    let mut cases: Vec<Tally> = (0..6).map(|_| held(0, 0, 3)).collect();
    cases.extend((0..14).map(|_| held(3, 3, 3)));
    let v = gate(Mode::Improve, &cases);
    assert!(v.pass, "{v:?}");
    assert!((v.p_value.unwrap() - 0.03125).abs() < 1e-12);
    // 5 turned is p = 0.0625: beyond the floor, not significant.
    let mut weaker: Vec<Tally> = (0..5).map(|_| held(0, 0, 3)).collect();
    weaker.extend((0..15).map(|_| held(3, 3, 3)));
    assert_eq!(
        gate(Mode::Improve, &weaker).reason.as_deref(),
        Some("not_significant")
    );
}

#[test]
fn mcnemar_matches_the_binomial_tail() {
    assert_eq!(mcnemar_exact(0, 0), 1.0);
    assert_eq!(mcnemar_exact(3, 3), 1.0);
    assert!((mcnemar_exact(1, 9) - 2.0 * 11.0 / 1024.0).abs() < 1e-12);
    assert!((mcnemar_exact(9, 1) - mcnemar_exact(1, 9)).abs() < 1e-15);
    // Large counts stay finite and tiny.
    let p = mcnemar_exact(0, 400);
    assert!(p > 0.0 && p < 1e-100, "{p}");
}

#[test]
fn a_configurations_digest_covers_every_part_it_changes() {
    let tools = vec![ToolDefinition::function(
        "zoom",
        "Open a line.",
        json!({"type": "object"}),
    )];
    let base = configuration_digest("system", "doc", &tools);
    assert_ne!(base, configuration_digest("system!", "doc", &tools));
    assert_ne!(base, configuration_digest("system", "doc!", &tools));
    let mut described = tools.clone();
    described[0].description = "Open a line, closer.".into();
    assert_ne!(base, configuration_digest("system", "doc", &described));
    // Part boundaries count: moving a byte between parts changes it.
    assert_ne!(
        configuration_digest("ab", "c", &tools),
        configuration_digest("a", "bc", &tools)
    );
    let c: Configuration =
        serde_json::from_value(json!({"system": "s", "tools": {"zoom": "d"}})).unwrap();
    assert_eq!(c.tools["zoom"], "d");
    assert!(
        serde_json::from_value::<Configuration>(json!({"compact": "x"})).is_err(),
        "compressor prompts are not a configuration's"
    );
}

/// `n` held-out cases where every arm passes every repeat.
fn steady(n: u32) -> Vec<Tally> {
    (0..n).map(|_| held(3, 3, 3)).collect()
}

const SMALLER: ToolTokens = ToolTokens {
    baseline: 2_000,
    candidate: 1_500,
};

#[test]
fn trim_holds_the_pass_rate_with_a_smaller_tool_block() {
    let v = gate_sized(Mode::Trim, &steady(TRIM_MIN_HELD_OUT), SMALLER);
    assert!(v.pass, "{v:?}");
    assert_eq!(
        (v.baseline_tool_tokens, v.candidate_tool_tokens),
        (2_000, 1_500)
    );
    // Within the floor counts as holding: baseline 30, replica 29, candidate 29.
    let mut noisy = steady(TRIM_MIN_HELD_OUT);
    noisy[0] = held(3, 2, 2);
    assert!(gate_sized(Mode::Trim, &noisy, SMALLER).pass);
}

#[test]
fn trim_refuses_an_equal_or_larger_tool_block() {
    let cases = steady(TRIM_MIN_HELD_OUT);
    for (baseline, candidate) in [(2_000, 2_000), (2_000, 2_400), (0, 0)] {
        let v = gate_sized(
            Mode::Trim,
            &cases,
            ToolTokens {
                baseline,
                candidate,
            },
        );
        assert_eq!(
            v.reason.as_deref(),
            Some("not_smaller"),
            "{baseline} -> {candidate}"
        );
    }
    // Without sizes, a trim is never smaller.
    assert_eq!(
        gate(Mode::Trim, &cases).reason.as_deref(),
        Some("not_smaller")
    );
}

#[test]
fn trim_needs_enough_held_out_cases_and_no_regression() {
    let few = gate_sized(Mode::Trim, &steady(TRIM_MIN_HELD_OUT - 1), SMALLER);
    assert_eq!(few.reason.as_deref(), Some("too_few_held_out"));
    let mut worse = steady(TRIM_MIN_HELD_OUT);
    worse[0] = held(3, 3, 0);
    assert_eq!(
        gate_sized(Mode::Trim, &worse, SMALLER).reason.as_deref(),
        Some("regression")
    );
    let mut must = steady(TRIM_MIN_HELD_OUT);
    must[0] = held(3, 3, 2);
    must[0].must_pass = true;
    assert_eq!(
        gate_sized(Mode::Trim, &must, SMALLER).reason.as_deref(),
        Some("must_pass")
    );
}

#[test]
fn a_mode_reads_back_as_stored() {
    for mode in [Mode::Improve, Mode::Hold, Mode::Trim] {
        assert_eq!(Mode::parse(mode.as_str()), Some(mode));
        assert_eq!(
            serde_json::to_value(mode).unwrap(),
            json!(mode.as_str()),
            "the API and the database spell it alike"
        );
    }
    assert_eq!(Mode::parse("loose"), None);
}
