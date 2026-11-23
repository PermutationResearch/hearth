# Agent workflow: landing, cross-vendor review, a session board, fresh handoff — plan

**Status:** W-D1 to W-D6 approved by the owner as recommended (2026-11-04: "Approve as
recommended"). That approves the decisions, not a build: each slice needs the owner's go-ahead.
W-D7 came up afterwards and was approved as recommended the same day ("Approve W-D7"). Slice 1
is written ([as built](#as-built-slice-1-2026-11-04)); slices 2 to 6 are not started. Findings come from reading the code at
`origin/feat/integration-candidate` `5766560a` (PR #13). No code was run for this plan.
PR #14 and `feat/review-findings-card` are not part of that commit.

**Why.** The owner pasted notes on another developer's workflow (2026-11-04) and asked
for them for Hearth: review by a model from another vendor before merge, handoff instead
of compaction, side agents with their own worktree and a depth limit, and a session
board with phone approvals. The notes are second-hand, and their claims were not checked.
That workflow's author says the review is what lets them be hands-off. Nothing here shows
it would do the same for Hearth.

**Relation to the current goal.** None of this is in the runner's pieces 0 to 6 or in
slices 1 to 5, and none of it unblocks them. Those still need the GitHub App and a Linux
KVM host.

## What holds today

| Idea | Already there | Where | Missing |
|---|---|---|---|
| Depth limit | `MAX_DEPTH = 2`, at most 4 running children | `threads/agents.rs` | Nothing |
| A worktree per child | `spawn_agent` takes `worktree: true`, branch `hearth/agent-<key>`, recorded in `machine_worktrees` | `threads/agents.rs`, migration 10 | It is opt-in |
| Landing work | Fleet and Heartbox publish through fixed scripts: a `merge-tree` candidate, a verify check, then `merge --ff-only`, with repository config unused and recovery after a crash. Heartbox adds a person's selected review, with undo, cancel and recover routes | `fleet/integration.rs`, `fleet/integration_scripts.rs`, `heartbox/publisher.rs`, `heartbox/review_http.rs` | **`spawn_agent` worktrees can't use it.** They can only be listed and removed (`threads/changes.rs`), so their work reaches the parent only if an agent merges it with `bash` |
| Review before a decision | `improvement::gate` combines an eval verdict and a credential-less critic, for self-improvement drafts only | `improvement.rs` | Any review of a thread's work |
| Another model | Admins' list for children approved as O-D1; phase 2 not built. A child takes `parent.model` | `thread-orchestration.md`, `threads/agents.rs` | A way to call a second model on work |
| Handoff | Successor threads, started only by a person, copy the whole memory log and share the budget | `threads/successors.rs`, migration 33 | Starting without that copy |
| Reading an old thread | `thread_search` with `thread`, or `scope: "history"` | `threads/search.rs` | Reading a known event by its seq |
| Board | Per-machine list with working, attention, idle and ended filters; `MissionBoard` for one coordinator; a team-wide thread route | `pages/MachineThreads.tsx`, `/api/v1/teams/{team}/threads` | A team-wide page, branch, a one-line summary |
| Phone | Installable console and a service worker. Alerts use the browser's `Notification` while the page runs | `web/console/public/sw.js` (no `push` handler), `pages/InboxPage.tsx` | Web Push |

## Rules this plan keeps

The owner's rules for child agents ([child agent governance](child-agent-governance.md))
apply to everything here: a child runs under the person's authority, counts against the
same budget and egress allowlist, is journaled under the parent, and its "done" approves
nothing. Only people decide, and an agent gets no approve or land tool (O-D4).

## Decisions

All six approved as recommended on 2026-11-04.

- **W-D1. Who lands a child's branch?** Recommended: a person, always. CG-D2 lets the
  root thread accept a task claim, but accepting a claim and changing the parent's branch
  are different acts, and the notes say the merge stays the owner's approval. The
  alternative, letting the root thread land, is faster but leaves no person in the loop in
  `auto` mode.
- **W-D2. Where does a landing go?** Recommended: into the branch the parent's checkout is
  on, as a local merge. It never pushes, so nothing reaches `main` or a remote through this
  step. The alternative, opening a PR, needs GitHub credentials on or for the machine,
  which is a separate design.
- **W-D3. Should a child get a worktree by default?** Recommended: yes inside a git
  checkout, with `worktree: false` to opt out, and today's behavior outside one. The cost
  is one more worktree per child, including children that only read. Only after slice 1,
  or branches pile up with no way home.
- **W-D4. What may leave for a second vendor?** This sends a repository's code to another
  company, so it is the owner's call. Recommended: off by default. A team admin names the
  review model. What is sent is the child's task and its diff, after Hearth's redaction
  rules. The reviewer has no tools. The alternative, a reviewer that reads the whole
  repository, would catch more but needs a child on another model (phase 2 of thread
  orchestration) and runs where a hostile diff can steer it.
- **W-D5. Does a bad review block landing?** Recommended: no. The finding and verdict sit
  on the landing card, and "not reviewed" is shown as plainly when the reviewer failed. The
  person still decides. `improvement::gate` does block on a non-pass, because no person is
  deciding at that moment. The alternative, an extra "land anyway" step on a concern, is
  safer and adds a click.
- **W-D6. Is phone push wanted, given where notifications travel?** Web Push goes through
  Apple's or Google's servers. Recommended: yes, with no content in the notification: "A
  decision is waiting", and the page loads the rest after sign-in. On iPhone the console
  must be installed to the home screen first. A native app is not proposed.

Raised by reading the publication path, and also approved as recommended on 2026-11-04:

- **W-D7. What check must pass before landing, and who may land?** The publication path
  publishes only after a check passes. The check runs inside an isolated candidate, but under
  the landing person's account, and it runs code the child wrote. Recommended: the landing card
  is pre-filled with the root thread's `verify`, and a person confirms or types the command,
  which is recorded by its digest. With no command, there is no landing. A person who types
  `true` has decided that knowingly, and the record shows it. For the first version only the
  person who started the work may land, so agent-written code never runs under another
  editor's account. The alternative is to add an unverified publication stage for a person's
  decision, which needs no command but weakens a seal that `compile_fail` tests pin.

## Slices

Each slice is its own PR. Every new guard gets a replay under `tests/mutations/`. Choose
migration numbers at build: PR #14 uses 0095, and `0092` is contested. The base branch
depends on the merge order, which is the owner's and undecided.

### Slice 1: a person lands a child's branch (W-D1, W-D2)

This comes first because the review needs a decision to attach to.

**Use `fleet::integration::Integrator`; do not write a second merge script.** Read at
`5766560a`, not run. It is generic over `IntegrationExecutor`, and `Proposal.task` is already
optional for standalone proposals. The stages are `receive_bundle`, `prepare`,
`verify_outcome`, `publish_outcome` and `reconcile`. What a child's branch has to supply:

- **A passed check (W-D7).** `publish_outcome` takes only a sealed `VerifiedCandidate`, and
  `verify_outcome` refuses an empty script, while a child has `verify: None`. Do not pass a
  no-op `true` from code or loosen the seal: the record would call unchecked work verified.
- **A bundle.** Reuse the creation in `fleet/worker_scripts.rs` for the child's branch, with
  `allowed_paths: ["*"]` and `task: None`.
- **An attempt and epoch.** `worktree_landings` holds them, because `publish_outcome` fences on
  the epoch.
- **An executor** that runs as the person landing. Fleet's `FencedHome` and Heartbox's
  `Canonical` are the two examples to follow or share.
- **Durable storage,** `artifact_root`, outside the checkout, with cleanup.

Heartbox's `PublicationStore` belongs to its sessions and is not reused. Its undo lives in
`heartbox/publisher.rs`, not `Integrator`, so slice 1 has no undo: reversing a landing is a
new `git revert` by someone.

- **Route.** `POST /api/v1/teams/{team}/machines/{machine}/worktrees/{id}/land`. It uses a
  new `Action::LandWorktree`, which also needs its row in `tests/authz_table.rs`. It
  refuses anyone without a person's id, as `remove_worktree` does. It is a decision, so it
  needs a browser: `land_worktree` calls `require_browser`, and a CLI token is refused
  (`a_cli_token_cannot_land_work`, red proof `land-needs-a-browser`).
- **Reservation.** Migration: `worktree_landings`, in the pattern of `worktree_removals`
  (0026). Both the child and the parent are held idle from the check until git finishes, and
  run starts refuse while it is live. Unlike a removal, it may lapse only before the durable
  publication intent. After that, a stopped control plane has an uncertain effect, so
  `reconcile` must settle it before the reservation is released.
- **Refusals.** The child has uncommitted changes. The parent's checkout is dirty, or is not
  on the branch recorded at spawn. The worktree was removed or already landed. Nothing is
  forced.
- **Git must not run what an agent planted.** Agents can write `.git/config`, hooks and
  `.gitattributes`, and the person landing may not be the thread's starter. The publication
  scripts already never use repository config for merge, checkout, status, signing or hooks.
  Keep that property.
- **No direct ref update on a checked-out branch.** That moves `HEAD` and leaves the files
  behind, which shows up as a staged revert. The scripts already fast-forward instead, which
  updates the index and files and refuses to overwrite local ones.
- **A conflict changes nothing.** `merge-tree --write-tree` updates no ref or index on a
  conflict. Report the paths. Resolving them is a job for an agent in the child's worktree,
  followed by another landing.
- **An uncertain result is not retried blindly.** The scripts separate refusals before their
  durable intent from outcomes that may have taken effect. Keep that, and the recovery.
- **Record.** `worktree.landed` in both journals with the merge commit, the base and the
  person, plus an audit row. It closes no task: a claim is resolved separately (CG-D1).
- **Console.** A Land button on the child's worktree, with its diff from the latest
  `changes.snapshot` and a refresh if that snapshot is stale.

Red proofs: an agent's principal can land; landing while the child has a turn running; a
planted `post-merge` hook runs; a planted merge driver runs; a conflict leaves the parent
changed; landing twice.

#### As built (slice 1, 2026-11-04)

Owner's go-ahead: "Yes, build slice 1". The branch is `feat/land-worktree`, off PR #13's head
`5766560a`, so it depends on that merge. It passes on Linux, below.

Where it differs from the slice above:

- **`machine_worktrees.target_ref` is new.** The plan assumed the branch was recorded at
  spawn, and it was not: only the starting commit was. `spawn_agent` now records it. A worktree
  from before this, or from a detached HEAD, has no target and cannot land, so Hearth does not
  guess.
- **The route runs the landing in its own task.** A dropped HTTP request must not cancel a
  publication, and a check can take up to 30 minutes. The request waits for the task, so a
  caller sees the result. A client that gives up can read it from the worktree list.
- **Migration 96, not 95.** PR #14 holds 95.
- **Reservation: 45 minutes, for a crash before publishing.** It has to outlast the check.
  A control plane that stops mid-check holds both threads for up to that long.
- **Settling.** Asking to land again settles a `publishing` try before anything else, and takes
  no check, because it only observes. If it did not merge, it stays held until 3 minutes after
  publishing began, in case the lost command is still running.
- **`conflicting_paths` is new on `Integrator`,** because a refused `prepare` deliberately
  hides script output. It lists paths only.
- **No diff on the card.** The dialog links to the thread's changes rather than showing them.
- **An untracked file in the child's worktree refuses too.** Otherwise work could stay behind
  without anyone noticing. Files matched by `.gitignore` do not count.
- **No undo,** as the plan says.

Checks, on 2026-11-04.

On Linux in `fcnest` (Ubuntu 24.04 aarch64, rustc 1.99.1, Postgres 16, `-j1`, no root):

- `worktree_landing` 11 of 11, on the clean tree before and after the proofs. These use a real
  sshd and git, including planted hooks and merge drivers, a conflict, a reply lost after the
  merge and a publish lost before it.
- `worktree_removal` 1, `subagents` 9, `subagent_wakes` 4, `authz_table` 1, `migrations` 10,
  `runtime_role` 3, `fleet_integration` 26, `fleet_worker` 9, at the commit before the last test
  was added. Only the test file changed after that.
- 10 of 10 red proofs caught, each with its expected message. They were replayed by a local
  driver (apply, run `check`, restore) with the clean check first and last, not through
  `scripts/regression-mutation-check.sh`, which rebuilds the clean tree for every proof.
  Replaying found two proofs that proved nothing: one aimed at a branch no test reached, which
  now has a test, and one that did not compile.

Natively on macOS, with a private Postgres 16 (`-E UTF8`) and `HEARTH_TEST_DATABASE_ROLE=hearth_app`:

- `cargo clippy -D warnings` for the library, `worktree_landing` and `authz_table`, before the
  last test was added. Not re-run since.
- `authz_table` 1, `migrations` 10, `runtime_role` 3, `eval_configuration` 1, `eval_runs` 14,
  `purchase_gateway_e2e` 1 (Node 24, payment adapters' dependencies).
- `worktree_landing` cannot run there: `spawn_agent` makes no worktree on macOS.
- Console: `tsc` is clean, and `tests/pages.test.tsx` passes 82 of 82, including 2 new tests.

Not run: `hearth-control`'s other test files on this branch, the rest of the console suite, the
Land dialog in a real browser, the settling path past its 3-minute wait, a control plane that
actually stops mid-landing, and anything on a real Firecracker host.

### Slice 2: a worktree by default (W-D3)

- Omitting `worktree` inside a git checkout means true. Outside one, the child shares the
  directory instead of failing with exit 3. An explicit `true` outside a checkout still
  fails. The same `request_id` still returns the first child.
- Fleet workers do not change.
- Changing the `spawn_agent` description changes the tool list, so the digest in
  `docs/verification/evals/CONFIGURATION` moves and needs a real eval verdict.
  `scripts/eval_verdict_guard.py` enforces that on push.

Red proofs: a child in a checkout works in the parent's directory; a child outside a
checkout fails.

### Slice 3: review by another vendor's model (W-D4, W-D5)

- **Off until configured.** A team setting holds the review model, and only a team admin can
  set it. An agent cannot choose or change it.
- **No tools, no thread.** One model call, like the compaction summary
  (`compressor.complete` in `threads/compaction.rs`). A hostile diff can then produce a bad
  review but cannot run anything.
- **Input.** The task and the diff, passed through the redaction matcher, inside a fence with
  a per-review random id. The diff is treated as data. A size cap applies, and a truncated
  diff says so on the card.
- **Output.** A verdict of `pass`, `concern` or `unknown`, with findings, as
  `improvement::CriticVerdict` has. Reuse the finding shape from `feat/review-findings-card`
  rather than a second one. A malformed reply becomes `unknown`.
- **Budget and journal.** Its usage counts against the parent's budget. `review.requested`
  and `review.finished` go in the child's journal, with the model, the vendor and the diff's
  digest.
- **Stale reviews.** A verdict is for one diff digest. If the branch moves, the card reads
  "not reviewed".
- **Same vendor.** If the review model's vendor matches the work's, the card says so. It
  still runs.
- **When.** A person asks from the landing card. Automatic review on every claim costs tokens
  on work nobody may land, so that waits for evidence.

Limit: a reviewer that sees only the diff misses what the diff leaves out. "Pass" means this
model found nothing in this diff, and the card must say that, not "verified".

Red proofs: a `pass` lands anything without a person; an agent sets the review model; the
reviewer gets tools; a redacted secret reaches the request; a verdict survives a moved branch;
a failed review shows as `pass`.

### Slice 4: a session board

- A team-wide page over the existing `/api/v1/teams/{team}/threads`, grouped by the repository
  a thread is associated with, otherwise by machine. Filters reuse `threadMatchesFilter`.
- **Branch** comes from `machine_worktrees` for a child and the latest `changes.snapshot`
  otherwise, so the board never opens SSH or wakes a stopped machine.
- **Summary** comes from what already exists: the title and the latest agent progress line.
  A model-written summary per thread costs tokens on every list, so it is left out for now.
- A child with work to land shows on the attention filter. `MachineThreads` stays.

Tests go through the console's existing page tests. There is no new authority, so no replay
unless the list query changes who can see a thread.

### Slice 5: decisions on a phone (W-D6)

- Migration: `push_subscriptions`, per person and browser. Server keys are stored like other
  instance secrets. A `push` handler is added to `sw.js`.
- The payload names no thread, tool or text. Tapping opens the Inbox, where the page loads
  under the normal session. A deep link carries no secret.
- Sent on the events the Inbox already alerts on. Failed endpoints are dropped.
- Approving still goes through the same route and session rule as the desktop. Push adds no
  way to decide.

Red proofs: thread text in a payload; a subscription used by another person; a push approving
anything. A real push to a real phone can only be checked by the owner.

### Slice 6: starting fresh from a thread (eval first)

**Measure before building.** The notes say this beats a lossy summary, but Hearth's successor
already copies the whole log, not a summary. So the real question is whether a clean context
with search beats a full copy on Hearth's tasks. A new agent has to know what to look for, and
a copied log does not. Run the existing eval harness on both before committing.

If the eval supports it:

- `create_successor` takes `memory: "copy" | "fresh"`, default `copy`. It stays a person's
  action through the API, as migration 33 decided. There is no agent tool.
- `fresh` copies no log. It starts from the person's message and the predecessor's id. The
  journals still record the link and what was and was not copied.
- Budget, machine, working directory, mode and verify are as for any successor.
- A read tool for one event range of the predecessor, so a search hit can be read in full,
  with journal redaction applied. It is limited to the thread's own predecessor chain. This
  changes the tool list, so it needs an eval verdict like slice 2.
- Compaction stays. Long threads that nobody hands off still need it.

Red proofs: `fresh` copies memory; a thread reads a journal outside its chain through the new
tool; an agent starts a successor; a redacted span reads back in full.

## Order

Slice 1, then 2, then 3. Slice 4 can go in at any point and is the cheapest, while slice 5 needs
W-D6. Slice 6 starts only with its eval. Slices 2 to 5 of child agent governance are also open.
Slice 4 there (a child's "done" is a claim) sits beside slice 1 here but neither needs the other.

## Build and verification

- Per slice: fmt, clippy and the named test files, plus that slice's replays. Report what was
  not run.
- A Linux run means stopping live, because `fcnest` and live are both LaCie-backed and must not
  run together. The whole `hearth-control` suite took about 2h45m at `-j1`, so run a full pass
  only before a merge, and name the test files otherwise.
- A pass needs care: 12 test files compile to nothing without `--features synthetic-provider`,
  and 7 need the `hearth_app` role. Check test counts, not just exit codes.
- Slices 1 and 2 need real git in tests and no KVM. Slice 1's scripts use `flock`, and
  `fleet_integration` and `fleet_driver` fail on macOS (`ulimit -v`, no `flock`), so expect its
  tests to need Linux, and therefore `fcnest` with live stopped. Slice 3 needs a second vendor's
  key for one real call, as an ignored test. A fake model proves only the wiring.

## Not proposed

- **A new depth or fan-out rule.** `MAX_DEPTH` and `MAX_RUNNING` already do this.
- **An agent tool to land, or landing on a `pass`.** A review feeds a person's decision.
- **Pushing or merging to `main` from this step.**
- **Model-written branch names.** `hearth/agent-<key>` is stable and safe to quote in scripts,
  and a model's name would go into a shell script. A display label could be added later.
- **Removing compaction,** or starting a successor automatically.
- **A native phone app.**
- **A reviewer on Claude Code or Codex.** Native children are blocked in thread orchestration.
- **Claiming a cross-vendor review catches more.** Nothing has measured it here.
