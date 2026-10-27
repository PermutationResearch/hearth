use std::collections::{HashMap, HashSet};

use hearth_optchat::{Limits, LogEntry, MessageKind, NodeSource, Tree};

#[test]
fn rendered_memory_and_zoom_match_the_reviewed_fixture() {
    let limits = Limits {
        node_bytes: 24,
        view_bytes: 120,
        context_bytes: 128,
    };
    let mut tree = Tree::new(limits);
    let mut log = Vec::new();
    let mut nodes = HashMap::new();
    for (i, kind) in [
        MessageKind::User,
        MessageKind::Talk,
        MessageKind::Tool,
        MessageKind::Talk,
    ]
    .into_iter()
    .enumerate()
    {
        let entry = LogEntry::new(kind, "long message ".repeat(10), i as i64);
        log.push(entry.clone());
        tree.push(entry);
    }
    let mut trace = format!("waiting for {} summaries\n", tree.pending());
    assert!(tree.render().is_err());
    loop {
        let plan = tree.plan(4, &HashSet::new());
        for resolved in plan.verbatim {
            nodes.insert(resolved.part, resolved.node);
        }
        if plan.build.is_empty() {
            break;
        }
        for part in plan.build {
            let resolved = tree.resolve(
                part,
                format!("summary {}+{}", part.start(), part.span()),
                NodeSource::Compressor,
            );
            nodes.insert(part, resolved.node);
        }
    }
    trace.push_str(&format!("ready\n{}\n", tree.render().unwrap()));
    tree.constrain_view(60);
    trace.push_str(&format!(
        "tightened\n{}\nzoom 0+4: {:?}\n",
        tree.render().unwrap(),
        tree.zoom(0, 4)
    ));
    let restored = Tree::restore(log, nodes, tree.state(), tree.limits()).unwrap();
    assert_eq!(restored.render(), tree.render());
    trace.push_str("restored: byte-identical\n");
    let expected = include_str!("fixtures/memory-lifecycle.expect");
    assert!(
        trace == expected,
        "memory output changed\n--- expected\n{expected}+++ actual\n{trace}"
    );
}
