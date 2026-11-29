//! hearth-control integration tests: machine tools: files, commands, previews, trials, renders, notes, skills and tasks.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_tools -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../changes.rs"]
mod changes;
#[path = "../command_writes.rs"]
mod command_writes;
#[path = "../debug_tool.rs"]
mod debug_tool;
#[path = "../edit_records.rs"]
mod edit_records;
#[path = "../file_edits.rs"]
mod file_edits;
#[path = "../hashline_edits.rs"]
mod hashline_edits;
#[path = "../integration_tools.rs"]
mod integration_tools;
#[path = "../lsp_tools.rs"]
mod lsp_tools;
#[path = "../machine_command.rs"]
mod machine_command;
#[path = "../machine_status.rs"]
mod machine_status;
#[path = "../machine_usage.rs"]
mod machine_usage;
#[path = "../note_proposals.rs"]
mod note_proposals;
#[path = "../notes.rs"]
mod notes;
#[path = "../notes_gate.rs"]
mod notes_gate;
#[path = "../previews.rs"]
mod previews;
#[path = "../project_specs.rs"]
mod project_specs;
#[path = "../real_code_tools.rs"]
mod real_code_tools;
#[path = "../render_samples.rs"]
mod render_samples;
#[path = "../renders.rs"]
mod renders;
#[path = "../skills.rs"]
mod skills;
#[path = "../task_audit_atomicity.rs"]
mod task_audit_atomicity;
#[path = "../task_evidence.rs"]
mod task_evidence;
#[path = "../tasks.rs"]
mod tasks;
#[path = "../try_in_clone.rs"]
mod try_in_clone;
#[path = "../upstream_driver.rs"]
mod upstream_driver;
#[path = "../upstream_fetch.rs"]
mod upstream_fetch;
#[path = "../upstream_store.rs"]
mod upstream_store;
#[path = "../workspace_reviews.rs"]
mod workspace_reviews;
#[path = "../worktree_removal.rs"]
mod worktree_removal;
