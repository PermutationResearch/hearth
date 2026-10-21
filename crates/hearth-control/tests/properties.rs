//! Properties of pure pieces the agent loop relies on, checked on random
//! inputs (proptest) rather than on hand-picked examples:
//!
//! - `apply_edits` (the language-server rename): any set of edits either is
//!   refused, or gives exactly what splicing them by hand gives; it never
//!   panics, whatever offsets a server sends.
//! - `portable_schema` (tool schemas sent to models): no numeric length or
//!   count bound survives anywhere, everything else is kept, and a second
//!   pass changes nothing.
//! - `sshexec::quote`: any string goes through a real `sh` unchanged.
use std::process::Command;

use hearth_control::sshexec::quote;
use hearth_control::tools::{apply_edits, portable_schema};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

/// What splicing `edits` into `text` should give, or `None` when the edits
/// cannot apply: out of range, inside a character, or overlapping once
/// sorted by position (equal positions keep their order).
fn spliced(text: &str, edits: &[(usize, usize, String)]) -> Option<String> {
    let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
    sorted.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::new();
    let mut at = 0;
    for (start, end, new) in sorted {
        if *start < at
            || start > end
            || *end > text.len()
            || !text.is_char_boundary(*start)
            || !text.is_char_boundary(*end)
        {
            return None;
        }
        out.push_str(&text[at..*start]);
        out.push_str(new);
        at = *end;
    }
    out.push_str(&text[at..]);
    Some(out)
}

fn edits() -> impl Strategy<Value = Vec<(usize, usize, String)>> {
    prop::collection::vec((0usize..24, 0usize..24, "[xé🙂]{0,3}"), 0..5)
}

proptest! {
    #[test]
    fn edits_apply_exactly_or_not_at_all(text in "[aé🙂\n ]{0,12}", edits in edits()) {
        let got = apply_edits(text.as_bytes(), &edits);
        match spliced(&text, &edits) {
            Some(want) => prop_assert_eq!(got, Ok(want.into_bytes())),
            None => prop_assert!(got.is_err(), "{:?} applied to {:?}", edits, text),
        }
    }
}

/// A JSON value shaped like a tool schema: objects with the keywords a
/// schema uses, length and count bounds among them (some not numbers),
/// nested in objects and arrays.
fn schema() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<u32>().prop_map(|n| json!(n)),
        any::<i32>().prop_map(|n| json!(n)),
        "[a-z ]{0,8}".prop_map(Value::String),
        any::<bool>().prop_map(Value::Bool),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec(
                (
                    prop_oneof![
                        Just("maxLength"),
                        Just("maxItems"),
                        Just("minItems"),
                        Just("description"),
                        Just("type"),
                        Just("items"),
                        Just("properties"),
                    ],
                    inner
                ),
                0..5
            )
            .prop_map(|pairs| {
                let mut map = Map::new();
                for (key, value) in pairs {
                    map.insert(key.to_owned(), value);
                }
                Value::Object(map)
            }),
        ]
    })
}

/// Whether a numeric `maxLength` or `maxItems` is left anywhere.
fn has_bound(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| {
            ((k == "maxLength" || k == "maxItems") && v.as_u64().is_some()) || has_bound(v)
        }),
        Value::Array(items) => items.iter().any(has_bound),
        _ => false,
    }
}

/// `value` without numeric bounds and without descriptions: what
/// `portable_schema` must keep as it was.
fn kept(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, v)| {
                    k.as_str() != "description"
                        && !((k.as_str() == "maxLength" || k.as_str() == "maxItems")
                            && v.as_u64().is_some())
                })
                .map(|(k, v)| (k.clone(), kept(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(kept).collect()),
        other => other.clone(),
    }
}

proptest! {
    #[test]
    fn a_portable_schema_has_no_bounds_and_keeps_the_rest(schema in schema()) {
        let portable = portable_schema(&schema);
        prop_assert!(!has_bound(&portable), "a bound is left in {}", portable);
        prop_assert_eq!(kept(&portable), kept(&schema));
        prop_assert_eq!(portable_schema(&portable), portable);
    }
}

proptest! {
    // Each case starts a shell.
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn any_quoted_string_reaches_the_shell_unchanged(text in "[^\u{0}]{0,24}") {
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {}", quote(&text)))
            .output()
            .unwrap();
        prop_assert!(out.status.success(), "{:?}", out);
        prop_assert_eq!(String::from_utf8(out.stdout).unwrap(), text);
    }
}
