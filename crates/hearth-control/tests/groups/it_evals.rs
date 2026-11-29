//! hearth-control integration tests: evaluations, OptChat memory, history search and redaction.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_evals -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../eval_cases.rs"]
mod eval_cases;
#[path = "../eval_configuration.rs"]
mod eval_configuration;
#[path = "../eval_gate.rs"]
mod eval_gate;
#[path = "../eval_graders.rs"]
mod eval_graders;
#[path = "../eval_real_model.rs"]
mod eval_real_model;
#[path = "../eval_runs.rs"]
mod eval_runs;
#[path = "../eval_tool_sets.rs"]
mod eval_tool_sets;
#[path = "../hybrid_history.rs"]
mod hybrid_history;
#[path = "../journal_redaction.rs"]
mod journal_redaction;
#[path = "../model_call_rules.rs"]
mod model_call_rules;
#[path = "../optchat_durability.rs"]
mod optchat_durability;
#[path = "../optchat_journal.rs"]
mod optchat_journal;
#[path = "../prompt_cache.rs"]
mod prompt_cache;
#[path = "../real_model_journey.rs"]
mod real_model_journey;
#[path = "../redaction_api.rs"]
mod redaction_api;
#[path = "../redaction_rules.rs"]
mod redaction_rules;
#[path = "../redaction_runs.rs"]
mod redaction_runs;
#[path = "../redaction_scan.rs"]
mod redaction_scan;
#[path = "../truncated_replies.rs"]
mod truncated_replies;
