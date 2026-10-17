//! The reference's behavioural fixture, replayed unchanged. It was generated
//! from Company OS `services/companyos-durable/memory-core.mjs` and is the
//! gate for this port: ranking, batching, byte counts and the view after
//! every step must match.

use hearth_optchat::{Limits, LogEntry, MessageKind, NodeSource, Part, Tree, most_due_pair};
use sha2::{Digest, Sha256};

const FIXTURE: &str = include_str!("fixtures/optchat.v1.conformance.json");

/// SHA-256 of `docs/company-os/optchat.v1.conformance.json` at Company OS
/// `main` `5da7e66ce`. Regenerating the fixture is a deliberate act: update
/// the copy and this digest together, from the reference.
const FIXTURE_SHA256: &str = "ad7e45fc8263204288f65bf0a4dd4ea81ddf7f1ca86b60af713bdc3f1006e2e1";

fn fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE).expect("conformance fixture parses")
}

fn parts(value: &serde_json::Value) -> Vec<Part> {
    value
        .as_array()
        .expect("parts")
        .iter()
        .map(|pair| Part {
            level: u32::try_from(pair[0].as_u64().expect("level")).expect("level fits"),
            index: pair[1].as_u64().expect("index"),
        })
        .collect()
}

#[test]
fn the_fixture_is_the_reference_copy() {
    let digest: String = Sha256::digest(FIXTURE.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        digest, FIXTURE_SHA256,
        "the fixture was edited; the gate only means something unchanged"
    );
}

#[test]
fn ranking_matches_the_reference_fixture() {
    let fixture = fixture();
    let cases = fixture["ranking"].as_array().expect("ranking cases");
    assert!(!cases.is_empty());
    for case in cases {
        let view = parts(&case["view"]);
        let total = case["total"].as_u64().expect("total");
        let expected = case["expected"].as_i64().expect("expected");
        let got = most_due_pair(&view, total, |_| true).map_or(-1, |k| k as i64);
        assert_eq!(got, expected, "{}", case["name"]);
    }
}

#[test]
fn the_view_replays_the_reference_scenario() {
    let fixture = fixture();
    let scenario = &fixture["scenario"];
    let limits = Limits {
        node_bytes: scenario["limits"]["node_bytes"].as_u64().expect("node") as usize,
        view_bytes: scenario["limits"]["view_bytes"].as_u64().expect("view") as usize,
        context_bytes: 10_000,
    };
    let mut tree = Tree::new(limits);
    let mut rendered = 0;
    let steps = scenario["steps"].as_array().expect("steps");
    assert!(steps.len() > 50, "the scenario is the long one");
    for (n, step) in steps.iter().enumerate() {
        if let Some(append) = step.get("append") {
            let kind =
                MessageKind::from_tag(append["kind"].as_str().expect("kind")).expect("known kind");
            let text = append["text"].as_str().expect("text");
            // No text loaded: an unbuilt leaf counts the shared placeholder, as in every port.
            tree.push(LogEntry {
                kind,
                bytes: kind.tag().len() + 2 + text.len(),
                at: 0,
                text: None,
            });
        } else {
            let build = step["build"].as_array().expect("build");
            let part = Part {
                level: u32::try_from(build[0].as_u64().expect("level")).expect("level fits"),
                index: build[1].as_u64().expect("index"),
            };
            tree.resolve(
                part,
                build[2].as_str().expect("text").to_owned(),
                NodeSource::Compressor,
            );
        }
        assert_eq!(
            tree.view(),
            parts(&step["view"]).as_slice(),
            "step {n}: view"
        );
        assert_eq!(
            tree.view_bytes() as u64,
            step["bytes"].as_u64().expect("bytes"),
            "step {n}: bytes"
        );
        assert_eq!(
            tree.view_target().map(|target| target as u64),
            step["target"].as_u64(),
            "step {n}: batch target"
        );
        // Whenever every line is built the render is exactly the counted bytes.
        if let Ok(view) = tree.render() {
            assert_eq!(view.len(), tree.view_bytes(), "step {n}: render size");
            rendered += 1;
        }
    }
    assert!(
        rendered > 10,
        "the scenario renders often enough to check: {rendered}"
    );
}
