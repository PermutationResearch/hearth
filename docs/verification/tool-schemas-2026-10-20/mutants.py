# Each mutant: name, file, old, new, cargo test args, text the run must show.
MUTANTS = [
    ("bounds-sent-to-models", "crates/hearth-control/src/tools.rs",
     ".map(|s| ToolDefinition::function(s.name, s.description, portable_schema(&s.parameters)))",
     ".map(|s| ToolDefinition::function(s.name, s.description, s.parameters.clone()))",
     ["--test", "tool_definitions", "no_definition_sent_to_a_model_has_a_bounded_repetition"],
     "bounds sent to a model"),
]
