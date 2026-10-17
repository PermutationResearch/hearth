//! The point of the whole design: between batch reductions, every request
//! starts with the byte-identical prefix of the one before, so a provider's
//! prompt cache keeps hitting.

mod common;

use std::collections::HashSet;

use common::at;
use hearth_optchat::{Limits, LogEntry, MessageKind, NodeSource, Tree};

/// A compressor whose lines are near full size, as real ones are.
fn summarize_all(tree: &mut Tree) {
    loop {
        let plan = tree.plan(8, &HashSet::new());
        if plan.build.is_empty() {
            break;
        }
        for part in plan.build {
            let text = format!("s{}.{} ", part.level, part.index) + &"summary words ".repeat(33);
            tree.resolve(part, text, NodeSource::Compressor);
        }
    }
}

#[test]
fn between_batches_each_view_extends_the_last_one_byte_for_byte() {
    let mut tree = Tree::new(Limits::default());
    let mut previous: Option<(Vec<hearth_optchat::Part>, String)> = None;
    let (mut appends, mut batches, mut waits) = (0, 0, 0);
    for i in 0..600 {
        let kind = [MessageKind::User, MessageKind::Talk, MessageKind::Tool][i % 3];
        // Mostly longer than a node, so most lines need the compressor.
        let text = format!("message {i}: ") + &"lorem ipsum dolor ".repeat(20 + (i * 13) % 60);
        tree.push(LogEntry::new(kind, text, at(i as i64)));
        // A turn renders as soon as it may; it must wait for the new line.
        if tree.render().is_err() {
            waits += 1;
        }
        summarize_all(&mut tree);
        let view = tree.render().expect("everything is built");
        assert!(
            tree.view_bytes() <= Limits::default().view_bytes,
            "message {i}: over budget"
        );
        if let Some((parts, text)) = &previous {
            let appended =
                tree.view().len() == parts.len() + 1 && tree.view()[..parts.len()] == parts[..];
            if appended {
                let stem = text.strip_suffix("</chat>").expect("closing tag");
                assert!(
                    view.starts_with(stem),
                    "message {i}: the prefix changed without a batch"
                );
                appends += 1;
            } else {
                batches += 1;
            }
        }
        previous = Some((tree.view().to_vec(), view));
    }
    eprintln!("{appends} appends, {batches} batch reductions, {waits} turns that waited");
    assert!(
        batches >= 2,
        "600 messages must outgrow the budget more than once: {batches}"
    );
    assert!(appends > 550, "most steps only append: {appends}");
    assert!(
        waits > 550,
        "a long message's line is not shown until summarized: {waits}"
    );
}
