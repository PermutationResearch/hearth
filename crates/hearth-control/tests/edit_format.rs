//! A model's configured edit format selects which `edit_file` form it is
//! offered; leaving it unset changes nothing.

use hearth_control::Error;
use hearth_control::improvement::EditFormat;
use hearth_control::models::{ModelConfig, Models};
use hearth_control::tools::{self, Spec};
use serde_json::{Value, json};

fn config(extra: &str) -> ModelConfig {
    toml::from_str(&format!(
        "name = 'chat'\nkind = 'openai-compatible'\nbase_url = 'http://127.0.0.1:9/v1'\nmodel = 'm'\n{extra}"
    ))
    .unwrap()
}

/// What a model sees of each tool.
fn offered(specs: &[Spec]) -> Vec<(&'static str, &'static str, Value)> {
    specs
        .iter()
        .map(|s| (s.name, s.description, s.parameters.clone()))
        .collect()
}

fn edit_file(specs: &[Spec]) -> &Spec {
    specs.iter().find(|s| s.name == "edit_file").unwrap()
}

#[test]
fn edit_format_is_optional_and_spelled_as_the_enum_serializes() {
    assert_eq!(config("").edit_format, None);
    assert_eq!(
        config("edit_format = 'string_replace'").edit_format,
        Some(EditFormat::StringReplace)
    );
    assert!(
        toml::from_str::<ModelConfig>(
            "name = 'chat'\nkind = 'openai-compatible'\nbase_url = 'http://x/v1'\nmodel = 'm'\nedit_format = 'diff'"
        )
        .is_err(),
        "an unknown format is a configuration error"
    );
}

#[test]
fn patch_is_refused_until_it_names_an_implementation() {
    match Models::from_config(&[config("edit_format = 'patch'")], None, None) {
        Err(Error::Invalid(why)) => assert!(why.contains("patch"), "{why}"),
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("edit_format = 'patch' was accepted"),
    }
    assert!(Models::from_config(&[config("edit_format = 'string_replace'")], None, None).is_ok());
    assert!(Models::from_config(&[config("")], None, None).is_ok());
}

#[test]
fn an_unset_format_offers_every_tool_unchanged() {
    let mut specs = tools::builtin();
    tools::for_edit_format(&mut specs, None);
    assert_eq!(offered(&specs), offered(&tools::builtin()));
}

#[test]
fn string_replace_offers_only_the_exact_text_form() {
    let mut specs = tools::builtin();
    tools::for_edit_format(&mut specs, Some(EditFormat::StringReplace));
    let edit = edit_file(&specs);
    assert_eq!(
        edit.parameters["properties"],
        json!({"path": {"type": "string"}, "old": {"type": "string"}, "new": {"type": "string"}})
    );
    assert_eq!(edit.parameters["required"], json!(["path", "old", "new"]));
    assert!(!edit.description.contains("anchors"));
    let original = edit_file(&tools::builtin()).clone();
    assert_eq!(
        (edit.class, edit.changes, edit.machine, edit.replay),
        (
            original.class,
            original.changes,
            original.machine,
            original.replay
        ),
        "only what the model is offered changes, not how the call is governed"
    );
    let others = |specs: &[Spec]| {
        offered(specs)
            .into_iter()
            .filter(|(name, _, _)| !matches!(*name, "edit_file" | "read_file"))
            .collect::<Vec<_>>()
    };
    assert_eq!(others(&specs), others(&tools::builtin()));
}

#[test]
fn string_replace_models_are_not_told_to_give_anchors() {
    let mut specs = tools::builtin();
    tools::for_edit_format(&mut specs, Some(EditFormat::StringReplace));
    let read = specs.iter().find(|s| s.name == "read_file").unwrap();
    let original = tools::builtin()
        .into_iter()
        .find(|s| s.name == "read_file")
        .unwrap();
    assert!(
        original
            .description
            .contains("Give those anchors to edit_file")
    );
    assert!(
        !read.description.contains("anchors"),
        "{}",
        read.description
    );
    assert!(read.description.contains("`old`"));
    assert_eq!(
        read.parameters, original.parameters,
        "only the advice changes; read_file's arguments and output stay"
    );
}

#[test]
fn a_form_the_model_was_not_offered_is_refused_before_it_runs() {
    let anchored = json!({"path": "a", "anchors": ["1:ab"], "new": "x"});
    let exact = json!({"path": "a", "old": "y", "new": "x"});
    let refused =
        tools::edit_format_refusal(Some(EditFormat::StringReplace), "edit_file", &anchored)
            .expect("anchors are refused for a string_replace model");
    assert!(refused.is_error);
    assert!(
        tools::edit_format_refusal(Some(EditFormat::StringReplace), "edit_file", &exact).is_none()
    );
    assert!(tools::edit_format_refusal(None, "edit_file", &anchored).is_none());
    assert!(
        tools::edit_format_refusal(Some(EditFormat::StringReplace), "write_file", &anchored)
            .is_none()
    );
    // Neither form: the machine tool would answer with advice to give
    // anchors, so a string_replace model is told to give `old` instead.
    let neither = json!({"path": "a", "new": "x"});
    let refused =
        tools::edit_format_refusal(Some(EditFormat::StringReplace), "edit_file", &neither)
            .expect("a missing `old` is refused for a string_replace model");
    assert!(
        refused.is_error && !refused.text.contains("anchors"),
        "{}",
        refused.text
    );
    assert!(tools::edit_format_refusal(None, "edit_file", &neither).is_none());
}
