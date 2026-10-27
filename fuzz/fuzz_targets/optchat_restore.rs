//! Persisted view and cache coordinates are untrusted, including integer extremes.
#![no_main]
use std::collections::HashMap;

use hearth_optchat::{Limits, LogEntry, MessageKind, Node, Part, Tree, ViewState};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&count, coordinates)) = data.split_first() else {
        return;
    };
    let log: Vec<_> = (0..count)
        .map(|i| LogEntry::new(MessageKind::User, "fixture", i.into()))
        .collect();
    let mut nodes = HashMap::new();
    let mut parts = Vec::new();
    // A record selects a cache entry or a view line, then gives its level/index.
    for record in coordinates.chunks_exact(13) {
        let level = u32::from_le_bytes(record[1..5].try_into().unwrap());
        let index = u64::from_le_bytes(record[5..13].try_into().unwrap());
        let part = Part { level, index };
        if record[0] & 1 == 0 {
            parts.push(part);
        } else {
            nodes.insert(
                part,
                Node {
                    text: "summary".into(),
                    oldest_at: 0,
                },
            );
        }
    }
    let state = ViewState {
        parts,
        target: None,
    };
    if let Ok(tree) = Tree::restore(log.clone(), nodes.clone(), state.clone(), Limits::default()) {
        let mut next = 0_u64;
        for part in tree.view() {
            let span = 1_u64.checked_shl(part.level).expect("accepted level fits");
            let start = part.index.checked_mul(span).expect("accepted start fits");
            assert_eq!(start, next);
            next = start.checked_add(span).expect("accepted end fits");
        }
        assert_eq!(next, log.len() as u64);
        let restored = Tree::restore(log, nodes, state, Limits::default())
            .expect("accepted state restores again");
        assert_eq!(restored.render(), tree.render());
    }
});
