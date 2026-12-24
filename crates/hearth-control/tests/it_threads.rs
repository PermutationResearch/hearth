//! hearth-control integration tests: threads, tasks, teammates and routines.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_threads -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod ahp;
mod approval_rules;
mod boards;
mod configuration_reload;
mod detached_calls;
mod goal_runs;
mod loops;
mod person_commands;
mod questions;
mod read_only_commands;
mod routines;
mod subagent_wakes;
mod subagents;
mod teammate_dispatch;
mod teammates;
mod thread_code_tools;
mod thread_properties;
mod thread_relay;
mod thread_search;
mod thread_successors;
mod thread_tools;
mod thread_triage;
mod threads;
mod tool_definitions;
mod tool_replay;
mod turn_checkpoints;
