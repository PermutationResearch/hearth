# OptChat on the thread journal (2026-10-20)

Plan: [optchat-journal-spike](../../plans/optchat-journal-spike.md). Guide:
[thread memory](../../operations/thread-memory.md). This continues
[optchat-durability-2026-10-19](../optchat-durability-2026-10-19/README.md).
That record left open a whole-process crash and a physical machine
stop/start.

**Status.**

- The scoped cases pass on aarch64 `fcnest` (PostgreSQL 16), with scripted
  models and FakeRpc hosts.
- A real guest stop/start, a real provider's cache figures and the
  real-stack gate (KVM + ZFS + x86_64) are **not done**.
- No continuous-workspace UI was built.

## What changed

- **The log comes from the journal** (`threads/run.rs`, `turn_entries`).
  Each turn's entries are computed from journal events inside the
  transaction that ends the turn.
  - The person's message keeps its own time. Before this change it took
    the time the turn ended.
  - Tool results written in that transaction, uncertain ones included, are
    now part of memory. Before, the event list was read before the
    transaction.
  - A turn on a thread that cannot run leaves no memory and says so in its
    end event (`"memory": false`).
- **Provenance** (migration 32, `memory.rs`). Each summary stores:
  - `digest`: SHA-256 of its place, its sources and its line;
  - `model_call`;
  - `prompt_sha256` for a compressor's line;
  - `made_at`.

  A compressor row with a digest must name its call and prompts (`CHECK`).
  Older rows keep NULLs. `scripts/ledger_column_guard.py` accepts the
  migration: the table's guard refuses every update.
- **Check and restore** (`threads/memory_check.rs`).
  - `rebuild_entries` replays the journal, with the runtime's turn
    boundaries.
  - `check_memory` compares, in one read-only repeatable-read snapshot.
  - `restore_memory` is for the local admin only (`thread.memory_repair`,
    audited). It refuses unless the log is a prefix of what the journal
    implies.
  - CLI: `hearth-control thread memory check|restore <id>`.
- **Test seams.** `Harness::attach` and `TestDb::existing` let a second
  process join a test database.
- **Cache blocks** (`crates/agent` transport and codecs, recorded in
  `crates/agent/PROVENANCE.md`). The view is sent as fixed 4-line blocks.
  See M1.

## Results

`tests/optchat_journal.rs`. Each case runs on real PostgreSQL with the
real HTTP router and the real thread service.

| Case | Test | Result |
|---|---|---|
| F1 journal authority | `the_memory_log_is_what_the_journal_implies`: a tool call, a turn failed by a 400, and summaries. The check is ok, with no retimed rows and every summary recorded. | ok |
| F2 concurrent writers | `checks_alongside_turns_and_summaries_always_agree_with_the_journal`: a second instance checks every 5 ms during 3 turns with summaries, and every check is ok. F3 also has two instances recovering at once, and exactly one resumes. | ok |
| F3 restart mid-summary | `a_killed_process_mid_summary_…`: the test binary runs itself as a child control plane, which sends the message and is SIGKILLed (signal 9 asserted) during the compressor call. | ok |
| F4 interrupted model call | `a_killed_process_mid_answer_…`: SIGKILLed during the main model call, after a `zoom` tool finished. | ok |
| F5 machine stop/start | `a_machine_stop_and_start_leave_the_thread_and_its_prefix_intact` | ok |
| F6 recoverable after summarization | `lost_memory_comes_back_from_the_journal_and_tampering_is_reported` | ok |
| M1 measurement | `measure_prefix_stability_and_compressor_cost` | ok; numbers below |
| Operator CLI | `the_operator_commands_check_and_restore_a_thread_from_its_journal`: the built `hearth-control` binary, run with a two-line config. `check` passes, then fails after damage. `restore` puts the rows back, and `check` passes again. The audit holds one `local_admin` row. | ok |

Details:

- **F3 restart mid-summary.**
  - A fresh instance recovers nothing until the lease runs out (1.5 s).
  - The journal prefix is unchanged.
  - The compressor outcomes are `abandoned, ok`.
  - The message is in memory exactly once, and message 0 is intact.
- **F4 interrupted model call.**
  - The turn completes once, and the main-call outcomes are
    `ok, ok, abandoned, ok`.
  - The finished tool's result is in the journal once, and in memory once.
  - The killed answer is not in memory.
- **F5 machine stop/start.** The thread answers while its machine is
  stopped and after it starts. Memory is untouched by both. Each view starts
  with the previous one's lines, and the system text is unchanged.
- **F6 recoverable after summarization.**
  - With the triggers disabled as the owner, log rows 1.. are deleted. The
    restore puts them back byte for byte, including times.
  - The digests then verify, and every message is readable through zoom.
  - A second restore changes nothing, and the thread goes on.
  - The member who started the thread is refused the restore, and the
    restore is audited once.
  - A changed summary line is reported as `mismatched`.
  - A changed message is reported as `differing`, and its leaf's summary as
    `mismatched`. The restore then refuses to write over it.
- **Replay rules.** Unit tests in `memory_check.rs`, 3/3:
  - a turn starts after its first `turn.started`;
  - a message that never ended gives way to the next;
  - an open turn adds nothing;
  - `"memory": false` adds nothing.

### Red proofs

Each mutant was applied to the VM copy, run against its target test, and
reverted (`mutants.py`, `run_mutants.py`, results in `mutants.json`). Each
went red at its intended assertion.

| Mutant | Red at |
|---|---|
| the log stamped at turn end | F1, `retimed: [0]` |
| a digest without the line | F6, "a tampered summary must be reported" |
| restore without the prefix check | F6, "must not be restored over" |
| `"memory": false` ignored | `a_turn_that_says_it_left_no_memory_adds_none` |
| the check without one snapshot (read committed) | F2, a torn version: expected 2, stored 4 |
| the view sent as one block | M1, "no turn had a marked view block to reuse" |
| the codec marks no block | both codec tests |

The last one is a race: it went red on its one run, and is not
deterministic.

### M1: prefix and compressor cost

24 turns, a 1,200-byte view budget so that it folds, and scripted models
with prompt caching on. Reuse is computed from the recorded request bodies:
a later request can read what an earlier one cached at its breakpoints, when
its block texts match up to there, within 20 blocks.

| | One block (before) | 4-line blocks (now) |
|---|---|---|
| turns measured | 23 | 23 |
| turns whose view started with the previous view's lines | 20 (3 folds) | 20 (3 folds) |
| previous view bytes / reused as whole lines | 14,028 / 10,925 | 14,028 / 10,925 |
| turns that could reuse a marked view block / did | none / none | 16 / 16 |
| bytes cacheable at block boundaries across turns, of 79,788 sent | 44,436 (system text only) | 53,678 |
| compressor calls / lines / line bytes | 25 / 25 / 2,765 | 25 / 25 / 2,765 |

**The finding, and the change.**

- **Before.** Each request put the view and the person's message in one
  block that changes every turn. A provider caching at block boundaries
  therefore reused only the system text.
- **The change.** Requests now cut the view every 4 lines
  (`ChatMessage::cache_blocks`, `Tree::render_blocks`), as UniiChat does,
  and mark the last whole block. That is three breakpoints: system, that
  block and the tail.
- **Effect.** Every turn that kept its view reads the previous turn's view
  blocks. The view lines after the last whole block and the new message are
  still not cached.
- **What these numbers are.** Bytes of prompt that are cacheable. They are
  not tokens, money or a provider's cache reads, and no real provider was
  called.
- **OpenAI.** OpenAI caches token prefixes, not blocks. The one-block layout
  already shared its prefix there; that was not measured either.

Codec tests check the wire shape:
`openai::tests::cache_blocks_become_text_parts_…` and
`anthropic::tests::cache_blocks_become_text_blocks_…`. With caching off, the
content stays one string, as before. The tree-level property is
`hearth-optchat` `prefix::between_batches_the_next_view_keeps_every_whole_block_of_the_last`:
over 300 messages, every whole block survives each append.

### M3: a real engine's prefix cache

`measure_real_engine_prefix_cache` is opt-in (ignored by default). It runs
a thread through Hearth's whole stack, with real PostgreSQL and the real
thread runner. The model is real: llama.cpp `llama-server` 9910 serving
`qwen2.5:1.5b`, the GGUF already in Ollama's store (no download), with one
slot and `-c 16384`. It is both the chat model and the compressor.

The cached counts are what llama.cpp reported in
`usage.prompt_tokens_details.cached_tokens`, recorded by Hearth's ledger.
Numbers are in `real-engine-inline.json` and `real-engine-background.json`.

| Over 6 turns | Inline compaction | Background compaction |
|---|---|---|
| Turn calls | 6 | 6 |
| Turn prompt tokens served from cache | 18,667 of 23,297 (80%) | 22,296 of 23,261 (96%) |
| Turns 2–6 only | 18,663 of 19,410 (96%) | 18,639 of 19,374 (96%) |
| First turn | 4 of 3,887 (cold engine) | 3,657 of 3,887 (warm from the previous run) |
| Compressor calls, prompt tokens from cache | 3, 2,462 of 3,423 | 3, 2,457 of 3,411 |

**What this shows.**

- **The prefix holds on a real engine.** On a token-prefix cache, the
  view's stable prefix works through the real stack: after the first turn,
  about 96% of each turn's prompt came from cache. The uncached rest was 59
  to 275 tokens per turn: the new message and the view's new lines.
- **Background compaction changed nothing here.** The engine kept both the
  chat and the compressor prefixes. The overall difference is the warm
  engine on the second run's first turn.
- **What it does not show.** These are a small local model's token counts,
  not money. Anthropic's block-boundary cache (the 4-line blocks) still has
  no real reading: that needs a key.
- **Found on the way.** llama.cpp refused every turn until Hearth stopped
  sending schema bounds as grammar constraints
  ([tool-schemas](../tool-schemas-2026-10-20/README.md)).

## Checks run

On aarch64 `fcnest`, with `--release --locked --offline` and
`hearth-control` at opt-level 0. Each check ran on a different state of the
tree, so the counts are not added together.

| Check | State of the tree | Result |
|---|---|---|
| `hearth-control` and `hearth-optchat`, all tests | before the cache blocks | 364 passed, 0 failed, 3 ignored |
| the same, `HEARTH_TEST_DATABASE_ROLE=hearth_app` (control only) | before the cache blocks | 345 passed, 0 failed, 3 ignored |
| `cargo test --workspace` | with the cache blocks, before the CLI test | 941 passed, 0 failed, 30 ignored (928 / 29 before this spike) |
| `hearth-control`, `HEARTH_TEST_DATABASE_ROLE=hearth_app` | final | 346 passed, 0 failed, 3 ignored |
| `tests/optchat_journal.rs`, three runs in a row | final | 8 passed, 0 failed, 1 ignored, each run |
| codec, transport and `hearth-optchat` tests | with the cache blocks | all passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | final | clean |
| `cargo fmt --all -- --check` | final | clean |
| `scripts/check-before-commit.sh` on the spike's files | final | every hook passed or skipped |

On the commit hooks: the gitleaks hook scans only the staged diff, and
nothing was staged, so `gitleaks dir` was also run on the new and changed
files: no leaks. Nothing is committed.

## Not covered

- A real guest stop/start. F5 is at the FakeRpc level, and F4 shows the
  conversation does not need the guest.
- An uncertain (running) tool under a process kill. The in-process
  `thread_tools::a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again`
  covers "uncertain = never re-run". F4 covers a finished tool.
- Background compaction. Summaries are still built inline at turn start.
- Restore of summaries or the view. `restore_memory` puts back log rows
  only. What a turn does with a lost summary or view was not exercised.
