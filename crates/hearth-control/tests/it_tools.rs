//! hearth-control integration tests: the tools an agent may call, their approvals and records.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_tools -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod changes;
mod command_writes;
mod debug_tool;
mod desktop_tools;
mod desktop_view;
mod edit_records;
mod file_edits;
mod hashline_edits;
mod integration_tools;
mod lsp_tools;
mod machine_command;
mod machine_status;
mod machine_usage;
mod mcp;
mod note_proposals;
mod notes;
mod notes_gate;
mod previews;
mod project_specs;
mod real_code_tools;
mod render_samples;
mod renders;
mod research_tools;
mod skills;
mod task_audit_atomicity;
mod task_evidence;
mod tasks;
mod try_in_clone;
mod upstream_driver;
mod upstream_fetch;
mod upstream_store;
mod workspace_reviews;
mod worktree_removal;
