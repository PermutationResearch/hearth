//! hearth-control integration tests: evaluations, improvement, OptChat memory, history search and redaction.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_evals -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod benchmarks;
mod eval_cases;
mod eval_configuration;
mod eval_gate;
mod eval_graders;
mod eval_real_model;
mod eval_runs;
mod eval_tool_sets;
mod hybrid_history;
mod improvement;
mod improvement_http;
mod improvement_observer;
mod journal_redaction;
mod model_call_rules;
mod optchat_durability;
mod optchat_journal;
mod prompt_cache;
mod real_model_journey;
mod redaction_api;
mod redaction_rules;
mod redaction_runs;
mod redaction_scan;
mod truncated_replies;
