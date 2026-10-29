//! Any file text, any anchors and any replacement through the anchored edit:
//! it never panics, and it agrees with a plain reference model (split into
//! lines, compare every listed line's hash, splice). Anchors are parsed the
//! way `edit_file` parses the model's arguments.
#![no_main]
use hearth_hashline::{apply, Anchor, AnchorRange, LineHash};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, Vec<&str>, &str)| {
    let (text, anchors, new) = input;
    let Ok(anchors) = anchors
        .iter()
        .map(|a| a.parse::<Anchor>())
        .collect::<Result<Vec<_>, _>>()
    else {
        return;
    };
    let Ok(range) = AnchorRange::new(&anchors) else {
        return;
    };
    let result = apply(text, &range, new);

    // Reference: lines with their terminators kept, so splicing is exact.
    let pieces: Vec<&str> = text.split_inclusive('\n').collect();
    let first = anchors[0].line.get();
    let last = first + anchors.len() - 1;
    let matches = last <= pieces.len()
        && anchors.iter().all(|a| {
            let piece = pieces[a.line.get() - 1];
            LineHash::of(piece.strip_suffix('\n').unwrap_or(piece)) == a.hash
        });
    assert_eq!(result.is_ok(), matches, "{text:?} {anchors:?}");
    if let Ok(applied) = result {
        let had_newline = pieces[last - 1].ends_with('\n');
        let mut replacement = new.to_owned();
        if !replacement.is_empty() && had_newline && !replacement.ends_with('\n') {
            replacement.push('\n');
        }
        let expected: String =
            pieces[..first - 1].concat() + &replacement + &pieces[last..].concat();
        assert_eq!(applied.text, expected);
    }
});
