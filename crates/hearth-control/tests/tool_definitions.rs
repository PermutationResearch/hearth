//! The tool definitions sent to models stay usable by engines that compile
//! a tool schema into a grammar (llama.cpp refuses large or nested bounded
//! repetitions): `maxLength` and `maxItems` move into the description,
//! nothing else changes.

use hearth_control::tools;
use serde_json::{Value, json};

fn bounds(schema: &Value, out: &mut Vec<(String, u64)>) {
    match schema {
        Value::Object(map) => {
            for (key, value) in map {
                if let ("maxLength" | "maxItems", Some(n)) = (key.as_str(), value.as_u64()) {
                    out.push((key.clone(), n));
                }
                bounds(value, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| bounds(item, out)),
        _ => {}
    }
}

#[test]
fn no_definition_sent_to_a_model_has_a_bounded_repetition() {
    let specs = tools::builtin();
    let definitions = tools::definitions(&specs);
    let mut declared = 0;
    for (spec, definition) in specs.iter().zip(&definitions) {
        let (mut source, mut sent) = (Vec::new(), Vec::new());
        bounds(&spec.parameters, &mut source);
        bounds(&definition.parameters, &mut sent);
        assert!(
            sent.is_empty(),
            "{}: bounds sent to a model: {sent:?}",
            spec.name
        );
        if !source.is_empty() {
            declared += 1;
            assert!(
                definition
                    .parameters
                    .to_string()
                    .to_lowercase()
                    .contains("at most"),
                "{}: its bounds must reach the model as text",
                spec.name
            );
        }
    }
    assert!(declared > 0, "the built-in schemas declare bounds");
}

#[test]
fn a_large_bound_moves_into_the_description_and_the_rest_stays() {
    let schema = json!({
        "type": "object",
        "properties": {
            "html": {"type": "string", "minLength": 1, "maxLength": 524_288},
            "note": {"type": "string", "description": "Why.", "maxLength": 20_000},
            "id": {"type": "string", "maxLength": 80},
        },
        "required": ["html"],
    });
    assert_eq!(
        tools::portable_schema(&schema),
        json!({
            "type": "object",
            "properties": {
                "html": {"type": "string", "minLength": 1, "description": "At most 524288 characters."},
                "note": {"type": "string", "description": "Why. (at most 20000 characters)"},
                "id": {"type": "string", "description": "At most 80 characters."},
            },
            "required": ["html"],
        })
    );
}
