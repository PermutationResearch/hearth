# Curated notes, phase 2: the `note` tool, proposals and the inbox (2026-10-21)

**Plan:** [notes](../../plans/notes.md), phase 2, and its "As built (phase 2)"
section.

**Done when (the plan):**
- only a team admin accepts team notes, and only the person accepts their
  own;
- a proposal is never in a prompt until accepted;
- acceptance is refused when it would break the cap;
- proposals reach the inbox;
- a scan redacts a proposal.

Each with a red proof.

## What was built

- **Migration 44 (`0044_note_proposals.sql`).**
  - **`note_proposals`.** Each row holds:
    - the kind, team and person;
    - the op, the target entry and the proposed text;
    - provenance: the thread, the call and the reply's seq;
    - the state, who decided it and when, and the entry acceptance added.
  - **Checks** keep each op to its shape: an add has no target, a remove
    no text.
  - **A trigger decides a proposal once,** and only a redaction may change
    its text. No delete or `TRUNCATE`.
  - **Two notification kinds:** `team_note_proposal` and
    `person_note_proposal`.
  - **Redaction.** The table joins `redaction_stores`.
- **`hearth_control::notes`.**
  - **`propose`.** It checks the arguments the way a person's write is
    checked. A replace or remove names its entry by its exact text. A
    thread may make at most 5 proposals.
  - **`proposals`.**
  - **`decide`.** It locks the row, and is refused once the proposal is
    decided. Accepting goes through `remove` then `add`, so the cap trigger
    applies after a replace's removal.
- **`threads::note_tool`.** It records the proposal and notifies the people
  who decide it, in one transaction:
  - for a team proposal, the team's admins and owners;
  - for a person proposal, the thread's starter.
- **`tools.rs`.** The `note` spec: `Inside`, no changes, no machine,
  `Replay::Never`.
- **`calls.rs`.** The tool's branch beside `todo`, since it needs the call
  id.
- **`Control`.**
  - **The listings** carry the proposals the caller may decide.
  - **`decide_team_note`** needs `ManageNotes`. **`decide_my_note`** is
    for the person whose notes they are.
  - **The audit** records the proposal and the entry it added, never the
    text.
- **Routes.** `POST /api/v1/{teams/{team},me}/notes/proposals/{id}/{accept,decline}`.
- **Console.**
  - **The Notes pages:** a "Proposed by agents" section (accept, edit then
    accept, decline), each item linked to its thread.
  - **The inbox:** labels and links for the two kinds.

## Tests

**Where they ran.**
- **Rust:** in the Lima VM `fcnest`, through `scripts/lima-dev.sh`: release
  builds with `hearth-control` at opt-level 0 and `-j1`, against Postgres
  16.15 in the VM.
- **Console:** vitest and jsdom in the VM.

| Run | Result |
|---|---|
| `cargo test -p hearth-control --no-fail-fast` | 101 suites: 554 passed, 0 failed, 15 ignored |
| The same as `hearth_app` | 101 suites: 554 passed, 0 failed, 15 ignored |
| Console `npm run typecheck` | clean |
| Console `npm test` | 30 files, 236 tests passed |

- **The ignored tests.** Nine of them are `real_code_tools.rs`, run by hand
  against a real rust-analyzer and gdb (another session's work, in the tree
  during these runs).
- **Never executed.** No run printed a "never executed" line.
- **Not run:** a browser smoke of the proposals section.

**`crates/hearth-control/tests/note_proposals.rs` (8 tests).**
- **The setup.** A real thread runner, PostgreSQL and SSH tools, with a
  scripted model.

- **`an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads`.**
  - **The tool's answer** says a person decides.
  - **Provenance.** The proposal names its thread, and its seq is the
    `assistant.message` that made the call.
  - **Who sees and hears of it.** The admin's listing shows it; the
    member's does not. The admin's inbox has the notification, with the
    note in its body; the member's does not.
  - **No prompt before acceptance.** A thread started before acceptance
    does not have the note. The member's accept gets 403.
  - **After acceptance,** the next thread has it. The audit has one
    `accept` row, which names the proposal and holds no text.
- **`a_persons_proposal_is_theirs_to_decide_and_may_be_edited`.**
  - **Only the person.** Bob's and an admin's accept get 404, and only
    the person is told.
  - **Editing.** Accepting with edited text stores the edit.
  - **Decided once.** A later decline gets 409.
- **`replace_and_remove_name_an_entry_by_its_text`.**
  - **What the tool refuses:** an entry no note matches, and a replace
    without text.
  - **A replace** removes the old entry and adds the new.
  - **A stale proposal.** A second proposal about the removed entry gets
    409, then can be declined.
- **`accepting_past_the_cap_is_refused_and_leaves_the_proposal`.** At a
  full cap, accept gets 409 ("remove one first") and the proposal stays.
  After a removal, accept succeeds.
- **`a_proposal_is_decided_once_and_never_changes`.**
  - **Through the API:** a decline with text gets 400, an unknown verb
    404, and an accept after a decline 409.
  - **At the database:** reopening, re-deciding, rewriting the text and
    deleting are refused.
- **`a_thread_proposes_a_bounded_number_of_notes`.**
  - **The bound.** The sixth call is refused, and five proposals exist.
  - **The inbox.** The admin has one unread notification for the thread.
- **`the_note_tool_proposes_inside_hearth_and_is_never_run_twice`.**
  - **The spec:** `Inside`, no machine, no changes, `Replay::Never`.
  - **Also kept:** `tool_replay`'s reviewed list of replayable tools is
    unchanged.
- **`a_scan_redacts_a_proposal_and_its_notification`.**
  - **The setup.** An AWS-shaped key, generated at run time, is in a
    proposed person note.
  - **The scan of its thread** leaves no copy in `note_proposals` or in
    the notification. The proposal holds the marker.

**`web/console/tests/notes.test.tsx` (4 new tests, 11 in all).**
- **An admin** accepts, edits then accepts (it sends `{"text"}`), and
  declines. Removals offer no Edit. A removed target is marked. Each item
  links to its thread.
- **A person** sees the proposals about their own notes.
- **A member** sees no proposals section.
- **Inbox links** for the two kinds go to the Notes pages.

## Red proofs

`mutants.py` lists 14 mutants. `run_mutants.py` applies each one in the
VM's copy, runs the test that must catch it, and puts the file back.

All 14 were caught: the named test failed. They ran on the committed code,
with `-j1`. Results: `mutants.json`; logs: `mutant-logs/`.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `member-decides-team-proposals` | deciding a team proposal needs only `ViewTeam` | `an_agents_proposal_waits_...` (the member's accept) |
| `anyone-decides-person-proposals` | a person proposal is found whoever asks | `a_persons_proposal_is_theirs_to_decide_and_may_be_edited` |
| `proposals-in-prompt` | the block takes waiting proposals too | `an_agents_proposal_waits_...` (the second thread) |
| `replace-keeps-old` | an accepted replace leaves the old entry | `replace_and_remove_name_an_entry_by_its_text` |
| `edit-ignored` | an edited text is dropped for the proposed one | `a_persons_proposal_is_theirs_...` |
| `decided-twice` | no check that a proposal is still waiting | `a_proposal_is_decided_once_and_never_changes` |
| `proposals-changeable` | drops the decide-once trigger | the same (the direct updates) |
| `every-member-told` | every member is notified of a team proposal | `an_agents_proposal_waits_...` |
| `wrong-provenance` | the seq of the run, not of the reply | the same |
| `unbounded-proposals` | the per-thread bound 100 times higher | `a_thread_proposes_a_bounded_number_of_notes` |
| `note-replayable` | `note` declared `Replay::Safe` | `tool_replay::only_the_reviewed_reading_tools_run_again_after_a_restart` |
| `proposals-not-scanned` | `note_proposals` left out of the scanned stores | `a_scan_redacts_a_proposal_and_its_notification` |
| `members-see-proposals` | members see the proposals section | vitest `shows a member the notes and the cap used, with nothing to change` |
| `proposal-notice-to-thread` | a team proposal's notification links to its thread | vitest `sends a proposal's notification to where it is decided` |

## Reproduce

```sh
scripts/lima-dev.sh cargo test --release --locked --offline -j1 \
  --config profile.release.package.hearth-control.opt-level=0 -p hearth-control --test note_proposals
scripts/lima-dev.sh sync
limactl shell fcnest -- bash -lc '. ~/.cargo/env && cd ~/hearth && \
  python3 docs/verification/note-proposals-2026-10-21/run_mutants.py'
```
