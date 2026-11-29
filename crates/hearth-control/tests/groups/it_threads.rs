//! hearth-control integration tests: threads, subagents, turns, approvals, routines and teammates.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_threads -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../ahp.rs"]
mod ahp;
#[path = "../approval_rules.rs"]
mod approval_rules;
#[path = "../boards.rs"]
mod boards;
#[path = "../configuration_reload.rs"]
mod configuration_reload;
#[path = "../detached_calls.rs"]
mod detached_calls;
#[path = "../goal_runs.rs"]
mod goal_runs;
#[path = "../loops.rs"]
mod loops;
#[path = "../person_commands.rs"]
mod person_commands;
#[path = "../questions.rs"]
mod questions;
#[path = "../read_only_commands.rs"]
mod read_only_commands;
#[path = "../routines.rs"]
mod routines;
#[path = "../subagent_wakes.rs"]
mod subagent_wakes;
#[path = "../subagents.rs"]
mod subagents;
#[path = "../teammate_dispatch.rs"]
mod teammate_dispatch;
#[path = "../teammates.rs"]
mod teammates;
#[path = "../thread_code_tools.rs"]
mod thread_code_tools;
#[path = "../thread_properties.rs"]
mod thread_properties;
#[path = "../thread_relay.rs"]
mod thread_relay;
#[path = "../thread_search.rs"]
mod thread_search;
#[path = "../thread_successors.rs"]
mod thread_successors;
#[path = "../thread_tools.rs"]
mod thread_tools;
#[path = "../threads.rs"]
mod threads;
#[path = "../tool_definitions.rs"]
mod tool_definitions;
#[path = "../tool_replay.rs"]
mod tool_replay;
#[path = "../turn_checkpoints.rs"]
mod turn_checkpoints;
