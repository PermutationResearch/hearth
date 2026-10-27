use std::collections::HashMap;

use hearth_optchat::{Limits, LogEntry, MessageKind, Node, Part, Tree, ViewState};

#[test]
fn persisted_coordinates_outside_the_log_are_rejected_without_arithmetic_panics() {
    for part in [
        Part {
            level: 64,
            index: 0,
        },
        Part {
            level: u32::MAX,
            index: 0,
        },
        Part {
            level: 1,
            index: 1_u64 << 63,
        },
        Part {
            level: 0,
            index: u64::MAX,
        },
    ] {
        let log = vec![LogEntry::new(MessageKind::User, "hello", 0)];
        let nodes = HashMap::from([(
            part,
            Node {
                text: "invalid".into(),
                oldest_at: 0,
            },
        )]);
        let result = Tree::restore(
            log,
            nodes,
            ViewState {
                parts: vec![part],
                target: None,
            },
            Limits::default(),
        );
        assert!(
            result.is_err(),
            "invalid persisted coordinate {part:?} was accepted"
        );
    }
}

#[test]
fn malformed_cached_coordinates_are_rejected_even_when_not_in_the_view() {
    let part = Part {
        level: 64,
        index: 0,
    };
    let result = Tree::restore(
        Vec::new(),
        HashMap::from([(
            part,
            Node {
                text: "orphan".into(),
                oldest_at: 0,
            },
        )]),
        ViewState {
            parts: Vec::new(),
            target: None,
        },
        Limits::default(),
    );
    assert!(
        result.is_err(),
        "overflowing cached coordinates must not enter a restored tree"
    );
}
