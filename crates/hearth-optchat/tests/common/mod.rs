#![allow(dead_code)]

use std::collections::HashSet;

use hearth_optchat::{Limits, LogEntry, MessageKind, NodeSource, Tree};

/// Unix seconds, one minute apart.
pub fn at(minute: i64) -> i64 {
    1_790_000_000 + minute * 60
}

/// Message `i`: user and agent take turns; `len` bytes of body after a tag.
pub fn message(i: usize, len: usize) -> LogEntry {
    let kind = if i.is_multiple_of(2) {
        MessageKind::User
    } else {
        MessageKind::Talk
    };
    LogEntry::new(kind, format!("m{i} ") + &"x".repeat(len), at(i as i64))
}

pub fn small() -> Limits {
    Limits {
        node_bytes: 64,
        view_bytes: 400,
        context_bytes: 10_000,
    }
}

pub fn tree_of(entries: impl IntoIterator<Item = LogEntry>, limits: Limits) -> Tree {
    let mut tree = Tree::new(limits);
    for entry in entries {
        tree.push(entry);
    }
    tree
}

/// A compressor that answers with a short line naming the node: long enough
/// that two never fit one line word for word.
pub fn summary(level: u32, index: u64) -> String {
    format!("s{level}.{index}-{}", "y".repeat(40))
}

/// Build every node, as a compressor that always answers would.
pub fn summarize_all(tree: &mut Tree) {
    loop {
        let plan = tree.plan(8, &HashSet::new());
        if plan.build.is_empty() {
            break;
        }
        for part in plan.build {
            tree.resolve(
                part,
                summary(part.level, part.index),
                NodeSource::Compressor,
            );
        }
    }
}
