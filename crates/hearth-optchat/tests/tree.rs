//! The tree's behaviour: tiling, budget, build order, zoom, fallback, and the
//! Hearth changes (waiting for summaries, the tool kind).

mod common;

use std::collections::HashSet;

use common::{at, message, small, summarize_all, summary, tree_of};
use hearth_optchat::{
    FALLBACK_MARK, Limits, LogEntry, MessageKind, NODE_BYTES, NodeSource, Part, Tree,
    UNBUILT_PLACEHOLDER, Unbuilt, Zoom, cap_text, cut_bytes, most_due_pair, prompts,
};

#[test]
fn the_view_tiles_the_whole_log_and_stays_in_budget() {
    let mut tree = Tree::new(small());
    for i in 0..200 {
        tree.push(message(i, 100));
        summarize_all(&mut tree);
    }
    let mut next = 0;
    for part in tree.view() {
        assert_eq!(
            part.start(),
            next,
            "the view covers every message once, in order"
        );
        next = part.end();
    }
    assert_eq!(next, 200, "the view reaches the newest message");
    assert!(tree.view_bytes() <= small().view_bytes, "view over budget");
    assert!(
        tree.view().iter().any(|part| part.level > 0),
        "old messages are merged"
    );
    assert_eq!(
        tree.view().last().unwrap().level,
        0,
        "the newest message keeps its own line"
    );
}

#[test]
fn short_messages_and_pairs_that_fit_need_no_compressor() {
    let mut tree = tree_of((0..4).map(|i| message(i, 10)), Limits::default());
    let plan = tree.plan(8, &HashSet::new());
    assert!(plan.build.is_empty(), "everything fits: {:?}", plan.build);
    let leaf = plan
        .verbatim
        .iter()
        .find(|r| r.part == Part { level: 0, index: 0 })
        .unwrap();
    assert_eq!(leaf.node.text, "user: m0 xxxxxxxxxx");
    assert_eq!(leaf.source, NodeSource::Verbatim);
}

#[test]
fn leaves_are_built_in_order_with_the_view_before_them_as_context() {
    let mut tree = tree_of((0..3).map(|i| message(i, 200)), small());
    let plan = tree.plan(8, &HashSet::new());
    assert_eq!(
        plan.build,
        vec![Part { level: 0, index: 0 }],
        "one leaf at a time"
    );
    tree.resolve(
        plan.build[0],
        "user: asked for the report".into(),
        NodeSource::Compressor,
    );
    let plan = tree.plan(8, &HashSet::new());
    assert_eq!(plan.build, vec![Part { level: 0, index: 1 }]);
    let request = tree.request(plan.build[0]).unwrap();
    assert!(
        request
            .user
            .starts_with("<chat>\nuser: asked for the report\n</chat>"),
        "{}",
        request.user
    );
    assert!(
        request
            .user
            .contains("Write this message as one line of at most 512 bytes:\ntalk: m1"),
        "{}",
        request.user
    );
    assert_eq!(request.system, prompts::COMPACT);
}

#[test]
fn a_view_with_an_unsummarized_line_is_not_rendered() {
    let mut tree = tree_of([message(0, 500)], small());
    assert_eq!(
        tree.render(),
        Err(Unbuilt {
            parts: vec![Part { level: 0, index: 0 }]
        }),
        "a turn waits instead of showing a cut that would change later"
    );
    assert!(
        tree.view_bytes() < 50,
        "an unbuilt line counts as the placeholder, not its message: {}",
        tree.view_bytes()
    );
    tree.resolve(
        Part { level: 0, index: 0 },
        "user: wrote a long note".into(),
        NodeSource::Compressor,
    );
    assert_eq!(
        tree.render().unwrap(),
        "<chat>\n0+1|user: wrote a long note\n</chat>"
    );
    assert!(!tree.render().unwrap().contains(UNBUILT_PLACEHOLDER));
}

#[test]
fn a_node_that_keeps_failing_becomes_a_fixed_cut() {
    let mut tree = tree_of([message(0, 500)], small());
    let leaf = Part { level: 0, index: 0 };
    let first = tree.give_up(leaf);
    assert_eq!(first.source, NodeSource::Fallback);
    assert!(
        first.node.text.starts_with("user: m0 xxx") && first.node.text.ends_with(FALLBACK_MARK)
    );
    assert!(first.node.text.len() <= small().node_bytes);
    assert_eq!(
        first.node.text,
        tree.fallback_text(leaf),
        "the same input always gives the same cut"
    );
    let view = tree.render().expect("a fallback line is a built line");
    assert!(view.contains(FALLBACK_MARK), "{view}");
}

proptest::proptest! {
    #[test]
    fn fallback_fits_every_small_node_limit(limit in 0usize..80) {
        let mut tree = tree_of(
            [message(0, 100), message(1, 100)],
            Limits { node_bytes: limit, view_bytes: 1000, context_bytes: 1000 },
        );
        let left = Part { level: 0, index: 0 };
        let right = Part { level: 0, index: 1 };
        for part in [left, right] {
            let (line, source) = tree.line_from_reply(part, " ");
            proptest::prop_assert_eq!(source, NodeSource::Fallback);
            proptest::prop_assert!(line.len() <= limit);
            tree.give_up(part);
        }
        let merged = tree.fallback_text(Part { level: 1, index: 0 });
        proptest::prop_assert!(merged.len() <= limit);
    }
}

#[test]
fn tool_messages_are_their_own_kind() {
    let entry = LogEntry::new(MessageKind::Tool, "bash `ls` exit 0: Cargo.toml src", at(0));
    assert_eq!(MessageKind::from_tag("tool"), Some(MessageKind::Tool));
    let mut tree = tree_of([entry], Limits::default());
    tree.plan(8, &HashSet::new());
    assert_eq!(
        tree.render().unwrap(),
        "<chat>\n0+1|tool: bash `ls` exit 0: Cargo.toml src\n</chat>"
    );
    let mut long = tree_of(
        [LogEntry::new(MessageKind::Tool, "y".repeat(2_000), at(0))],
        small(),
    );
    let plan = long.plan(8, &HashSet::new());
    let request = long.request(plan.build[0]).unwrap();
    assert!(
        request.user.contains("bytes:\ntool: yyy"),
        "{}",
        request.user
    );
}

#[test]
fn zoom_opens_a_line_into_its_halves_and_down_to_the_message() {
    let mut tree = Tree::new(small());
    for i in 0..64 {
        tree.push(message(i, 100));
        summarize_all(&mut tree);
    }
    let top = *tree.view().first().unwrap();
    assert!(top.level >= 2, "{top:?}");
    let Zoom::Lines(lines) = tree.zoom(top.start(), top.span()) else {
        panic!("expected lines");
    };
    let half = top.span() / 2;
    let lines: Vec<&str> = lines.lines().collect();
    assert_eq!(
        lines,
        [
            format!(
                "{}+{half}|{}",
                top.start(),
                summary(top.level - 1, top.index * 2)
            ),
            format!(
                "{}+{half}|{}",
                top.start() + half,
                summary(top.level - 1, top.index * 2 + 1)
            ),
        ]
    );
    assert_eq!(tree.zoom(5, 1), Zoom::Message(5));
    assert!(
        matches!(tree.zoom(3, 2), Zoom::Refused(_)),
        "unaligned line"
    );
    assert!(
        matches!(tree.zoom(0, 3), Zoom::Refused(_)),
        "not a power of two"
    );
    assert!(matches!(tree.zoom(64, 1), Zoom::Refused(_)), "past the log");
    assert_eq!(tree.date(3), Some(at(3)));
}

#[test]
fn a_merged_node_carries_the_oldest_time_under_it() {
    let mut tree = tree_of((0..2).map(|i| message(i, 10)), small());
    tree.plan(8, &HashSet::new());
    assert_eq!(
        tree.node(Part { level: 1, index: 0 }).unwrap().oldest_at,
        at(0)
    );
}

#[test]
fn a_reply_is_cut_to_the_node_size_and_an_empty_one_falls_back() {
    let tree = tree_of([message(0, 500)], small());
    let leaf = Part { level: 0, index: 0 };
    let (line, source) = tree.line_from_reply(leaf, &"é".repeat(100));
    assert!(line.len() <= 64 && source == NodeSource::Compressor);
    let (line, source) = tree.line_from_reply(leaf, "  \n");
    assert_eq!(source, NodeSource::Fallback);
    assert!(line.ends_with(FALLBACK_MARK) && line.len() <= 64, "{line}");
}

#[test]
fn a_skipped_leaf_holds_back_the_leaves_after_it() {
    let mut tree = tree_of((0..3).map(|i| message(i, 200)), small());
    let skip = HashSet::from([Part { level: 0, index: 0 }]);
    assert!(tree.plan(8, &skip).build.is_empty());
}

#[test]
fn helpers_keep_utf8_whole_and_the_scale_line_is_one_node() {
    assert_eq!(cut_bytes("aé", 2), "a");
    assert_eq!(cap_text("abcdef", 4), "ab\n[… 2 characters cut …]\nef");
    assert_eq!(
        prompts::SCALE.len(),
        NODE_BYTES,
        "the scale line must be exactly one node long"
    );
    assert!(prompts::SCALE.is_ascii());
}

#[test]
fn an_exact_tie_goes_to_the_oldest_pair() {
    // At 7 messages the level-1 pair over 0..4 and the level-0 pair over 4..6
    // are both due (7 - 3) / 2 = (7 - 5) / 1 = 2. The reference's fixture only
    // pins a near-tie, so this pins the exact one.
    let view = [
        Part { level: 1, index: 0 },
        Part { level: 1, index: 1 },
        Part { level: 0, index: 4 },
        Part { level: 0, index: 5 },
        Part { level: 0, index: 6 },
    ];
    assert_eq!(most_due_pair(&view, 7, |_| true), Some(0));
}
