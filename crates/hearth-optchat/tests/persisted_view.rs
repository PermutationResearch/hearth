//! The view is stored and restored as it was, not re-folded from message 0.

mod common;

use std::collections::{HashMap, HashSet};

use common::{message, small, summary};
use hearth_optchat::{LogEntry, Node, NodeSource, Part, RestoreError, Tree, ViewState};

/// Everything a store would hold.
struct Stored {
    log: Vec<LogEntry>,
    nodes: HashMap<Part, Node>,
    state: ViewState,
}

/// A thread where summaries arrive late: each step pushes a message, and only
/// some steps let the compressor catch up. Deterministic (a fixed LCG).
fn live_thread(steps: usize, seed: u64) -> (Tree, Stored) {
    let mut tree = Tree::new(small());
    let mut log = Vec::new();
    let mut nodes = HashMap::new();
    let mut state = seed;
    for i in 0..steps {
        let entry = message(i, 60 + (i * 37) % 140);
        log.push(entry.clone());
        tree.push(entry);
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // Build at most this many compressor nodes this step (often none).
        let budget = (state >> 61) as usize;
        for _ in 0..budget {
            let plan = tree.plan(1, &HashSet::new());
            for resolved in plan.verbatim {
                nodes.insert(resolved.part, resolved.node);
            }
            let Some(part) = plan.build.first().copied() else {
                break;
            };
            let resolved = tree.resolve(
                part,
                summary(part.level, part.index),
                NodeSource::Compressor,
            );
            nodes.insert(resolved.part, resolved.node);
        }
    }
    let state = tree.state();
    (tree, Stored { log, nodes, state })
}

/// What Company OS did on every load: replay the log with every node present.
fn refold(stored: &Stored) -> Tree {
    let empty = ViewState {
        parts: Vec::new(),
        target: None,
    };
    let mut tree = Tree::restore(Vec::new(), stored.nodes.clone(), empty, small()).unwrap();
    for entry in &stored.log {
        tree.push(entry.clone());
    }
    tree
}

#[test]
fn a_restored_thread_has_exactly_the_stored_view() {
    let mut diverged = 0;
    for seed in 0..40 {
        let (live, stored) = live_thread(150, seed);
        let restored = Tree::restore(
            stored.log.clone(),
            stored.nodes.clone(),
            stored.state.clone(),
            small(),
        )
        .unwrap();
        assert_eq!(restored.view(), live.view(), "seed {seed}");
        assert_eq!(restored.view_target(), live.view_target(), "seed {seed}");
        assert_eq!(restored.view_bytes(), live.view_bytes(), "seed {seed}");
        if refold(&stored).view() != live.view() {
            diverged += 1;
        }
    }
    eprintln!("re-folding gave another view in {diverged} of 40 threads");
    assert!(
        diverged > 0,
        "the scenario must include threads where re-folding from message 0 gives another view, \
         or this test proves nothing about persisting it"
    );
}

#[test]
fn a_restored_thread_carries_on_as_the_live_one_does() {
    let (mut live, stored) = live_thread(120, 7);
    let mut restored = Tree::restore(stored.log, stored.nodes, stored.state, small()).unwrap();
    for i in 120..160 {
        live.push(message(i, 90));
        restored.push(message(i, 90));
        common::summarize_all(&mut live);
        common::summarize_all(&mut restored);
        assert_eq!(restored.view(), live.view(), "after message {i}");
        assert_eq!(restored.render(), live.render(), "after message {i}");
    }
}

#[test]
fn a_stored_view_that_does_not_fit_the_log_is_refused() {
    let (_, stored) = live_thread(60, 3);
    let mut gap = stored.state.clone();
    gap.parts.remove(gap.parts.len() / 2);
    assert!(matches!(
        Tree::restore(stored.log.clone(), stored.nodes.clone(), gap, small()),
        Err(RestoreError::NotATiling(_))
    ));
    let mut short_log = stored.log.clone();
    short_log.pop();
    assert!(matches!(
        Tree::restore(
            short_log,
            stored.nodes.clone(),
            stored.state.clone(),
            small()
        ),
        Err(RestoreError::NotATiling(_))
    ));
    let merged = *stored
        .state
        .parts
        .iter()
        .find(|p| p.level > 0)
        .expect("a merged line");
    let mut nodes = stored.nodes.clone();
    nodes.remove(&merged);
    assert_eq!(
        Tree::restore(stored.log, nodes, stored.state, small()).err(),
        Some(RestoreError::Unbuilt(merged))
    );
}

#[test]
fn a_smaller_budget_tightens_a_stored_batch_without_refolding_on_restore() {
    let limits = hearth_optchat::Limits {
        view_bytes: 2048,
        ..small()
    };
    let log: Vec<_> = (0..32).map(|i| message(i, 90)).collect();
    let nodes: HashMap<_, _> = (0..32)
        .map(|i| {
            (
                Part { level: 0, index: i },
                Node {
                    text: summary(0, i),
                    oldest_at: common::at(i as i64),
                },
            )
        })
        .collect();
    let state = ViewState {
        parts: (0..32).map(|index| Part { level: 0, index }).collect(),
        target: Some(1024),
    };
    let mut tree = Tree::restore(log.clone(), nodes.clone(), state.clone(), limits).unwrap();
    assert_eq!(
        tree.state(),
        state,
        "restore alone must not refold the view"
    );
    assert!(tree.constrain_view(400));
    assert_eq!(
        tree.view_target(),
        Some(200),
        "the old batch must honor the tighter budget"
    );
    let constrained = tree.state();
    assert!(
        !tree.constrain_view(10_000),
        "a constraint cannot enlarge the budget"
    );
    assert_eq!(tree.limits().view_bytes, 400);
    assert_eq!(tree.state(), constrained);
    let restored = Tree::restore(log, nodes, constrained.clone(), limits).unwrap();
    assert_eq!(restored.state(), constrained);
    assert_eq!(restored.render().unwrap(), tree.render().unwrap());
}
