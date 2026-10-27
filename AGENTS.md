# Hearth agent instructions

## Rust review guidance

For Hearth Rust implementation and review, load the Codex `rust-best-practices`
skill adapted from [BeautifulRust](https://github.com/morganlinton/BeautifulRust),
including its `references/codex-hearth-review.md`. The owner's Codex installation
is at `/Users/cno/.codex/skills/rust-best-practices/SKILL.md`; if unavailable,
report that and use the same ownership, error propagation, async lifecycle,
resource cleanup and API-contract criteria directly.

Review the requested Rust scope before declaring implementation complete. For
review-only requests, report findings without changing production code. Record
the reviewed commit and whether working-tree changes were included. Separate
behavioral findings from optional style advice and state exactly which checks
ran. Existing project contracts, closer instructions, check scripts and build
environment take precedence over the skill's generic commands.

Preserve unrelated shared-checkout edits. Do not run deployment, installation or
shared-VM sync commands merely to perform a code review.

## Source integration

Read `docs/operations/source-integration.md` when combining work from multiple
chats, cleaning worktrees, or selecting source for a build/deployment. Keep
unfinished experiments separate from the integrated primary checkout; verify
and commit completed source rather than leaving it solely in a shared old tree.
