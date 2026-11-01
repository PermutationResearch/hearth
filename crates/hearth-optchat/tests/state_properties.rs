//! Generated schedules exercise the real pure memory core; no OS or model is simulated.
use std::collections::{HashMap, HashSet};

use hearth_optchat::{
    Limits, LogEntry, MessageKind, Node, NodeSource, Part, Tree, ViewState, Zoom, view_before,
};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::Direct(
            "tests/proptest-regressions/state_properties.txt",
        ))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn persisted_coordinates_are_checked_before_arithmetic(
        level in prop_oneof![0_u32..66, Just(u32::MAX)],
        index in prop_oneof![0_u64..10, any::<u64>()],
    ) {
        let part = Part { level, index };
        let nodes = HashMap::from([(part, Node { text: "stored".into(), oldest_at: 0 })]);
        let result = Tree::restore(
            Vec::new(), nodes, ViewState { parts: Vec::new(), target: None }, Limits::default(),
        );
        let valid = 1_u64.checked_shl(level)
            .and_then(|span| index.checked_mul(span).and_then(|start| start.checked_add(span)))
            .is_some();
        prop_assert_eq!(result.is_ok(), valid, "cached coordinate {:?}", part);
    }

    #[test]
    fn generated_memory_schedules_preserve_history_and_replay(
        operations in prop::collection::vec((0_u8..4, 0_usize..200, any::<bool>()), 1..65),
    ) {
        let mut tree = Tree::new(Limits { node_bytes: 64, view_bytes: 240, context_bytes: 512 });
        let mut log = Vec::new();
        let mut nodes = HashMap::new();
        for (step, &(operation, size, fallback)) in operations.iter().enumerate() {
            let before_view = tree.view().to_vec();
            let before_render = tree.render().ok();
            match operation {
                0 => {
                    let entry = LogEntry::new(MessageKind::User, "🙂".repeat(size), step as i64);
                    log.push(entry.clone());
                    tree.push(entry);
                }
                1 => {
                    let plan = tree.plan(4, &HashSet::new());
                    for resolved in plan.verbatim {
                        nodes.insert(resolved.part, resolved.node);
                    }
                    for part in plan.build {
                        let resolved = if fallback {
                            tree.give_up(part)
                        } else {
                            tree.resolve(part, format!("summary {}+{}", part.start(), part.span()), NodeSource::Compressor)
                        };
                        nodes.insert(part, resolved.node);
                    }
                }
                2 => { tree.constrain_view(size); }
                _ => {
                    tree = Tree::restore(log.clone(), nodes.clone(), tree.state(), tree.limits()).unwrap();
                }
            }
            // Independent coverage model: every message appears exactly once, in order.
            let mut next = 0_u64;
            for part in tree.view() {
                let span = 2_u64.pow(part.level);
                prop_assert_eq!(part.index * span, next, "step {}: {:?}", step, operations);
                next += span;
            }
            prop_assert_eq!(next, log.len() as u64, "step {}: {:?}", step, operations);
            for (index, entry) in log.iter().enumerate() {
                prop_assert_eq!(tree.entry(index as u64), Some(entry));
                prop_assert_eq!(tree.zoom(index as u64, 1), Zoom::Message(index as u64));
            }
            match tree.render() {
                Ok(rendered) => {
                    prop_assert_eq!(rendered.len(), tree.view_bytes());
                    if tree.view().starts_with(&before_view)
                        && let Some(before) = before_render {
                        let prefix = before.strip_suffix("</chat>").unwrap();
                        prop_assert!(rendered.starts_with(prefix), "changed frozen prefix at step {}", step);
                    }
                }
                Err(unbuilt) => prop_assert!(!unbuilt.parts.is_empty()),
            }
            let restored = Tree::restore(log.clone(), nodes.clone(), tree.state(), tree.limits()).unwrap();
            prop_assert_eq!(restored.state(), tree.state());
            prop_assert_eq!(restored.render(), tree.render());
        }
    }

    #[test]
    fn a_view_cut_before_any_message_restores_over_that_prefix_and_keeps_its_summaries(
        operations in prop::collection::vec((0_u8..2, 0_usize..200, any::<bool>()), 1..65),
        cut_at in any::<prop::sample::Index>(),
    ) {
        let mut tree = Tree::new(Limits { node_bytes: 64, view_bytes: 240, context_bytes: 512 });
        let mut log = Vec::new();
        let mut nodes = HashMap::new();
        for (step, &(operation, size, fallback)) in operations.iter().enumerate() {
            if operation == 0 {
                let entry = LogEntry::new(MessageKind::User, "x".repeat(size), step as i64);
                log.push(entry.clone());
                tree.push(entry);
            } else {
                let plan = tree.plan(4, &HashSet::new());
                for resolved in plan.verbatim {
                    nodes.insert(resolved.part, resolved.node);
                }
                for part in plan.build {
                    let resolved = if fallback {
                        tree.give_up(part)
                    } else {
                        tree.resolve(part, format!("summary {}+{}", part.start(), part.span()), NodeSource::Compressor)
                    };
                    nodes.insert(part, resolved.node);
                }
            }
        }
        let cut = cut_at.index(log.len() + 1) as u64;
        let view = view_before(tree.view(), cut, |part| nodes.contains_key(&part));
        // Independent model: the parts tile [0, cut) in order.
        let mut next = 0_u64;
        for part in &view {
            prop_assert_eq!(part.index << part.level, next, "cut {} of {:?}", cut, tree.view());
            next += 1_u64 << part.level;
        }
        prop_assert_eq!(next, cut, "cut {} of {:?}", cut, tree.view());
        // Every built line of the old view that ends by the cut is still there.
        for part in tree
            .view()
            .iter()
            .filter(|p| (p.index + 1) << p.level <= cut && (p.level == 0 || nodes.contains_key(p)))
        {
            prop_assert!(view.contains(part), "{:?} lost at cut {}", part, cut);
        }
        let kept: HashMap<Part, Node> = nodes
            .iter()
            .filter(|(p, _)| (p.index + 1) << p.level <= cut)
            .map(|(p, n)| (*p, n.clone()))
            .collect();
        let restored = Tree::restore(
            log[..cut as usize].to_vec(), kept, ViewState { parts: view.clone(), target: None }, tree.limits(),
        );
        prop_assert!(restored.is_ok(), "cut {} of {:?}: {:?}", cut, tree.view(), restored.err());
    }
}
