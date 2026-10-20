# Thread memory (OptChat) and its journal

A thread's journal (`thread_events`) is the record of what happened. Its
memory is derived from that record:

- the memory log (`thread_memory_log`);
- the one-line summaries (`thread_memory_nodes`);
- the view the model sees (`thread_memory_view`).

All of it lives in PostgreSQL, owned by the control plane and not by any
machine. A machine can stop, start or be replaced; the thread keeps its
memory.

## What memory holds

Each turn adds entries when it ends:

1. The person's message, at the time it was sent.
2. What the agent said.
3. Each tool's result, including results whose outcome is unknown after a
   restart ("uncertain"; such a tool is never run again).
4. Each failed check.

A failed, cancelled or stopped turn keeps what happened. A turn on a thread
that cannot run keeps nothing, and its end event says so (`"memory": false`).
Because entries come from journal events alone, the log can always be
rebuilt from the journal.

## Summaries are derived and checked

A summary is never edited. Each one is stored once (migration 32) with:

- **`digest`**: SHA-256 of its place, its sources and its line. The sources
  are the message for a leaf, or its two children's lines.
- **`model_call`**: the model call that made it, if any. The `model_calls`
  row holds the model and the cost.
- **`prompt_sha256`**: the compressor prompts it ran under.
- **`made_at`**: when it was stored.

Summaries stored before migration 32 have no provenance and are counted as
"unrecorded". A summary has no say over authorization, grants or tool
outcomes. Those are journal and ledger records, and memory only describes
them.

## Background compaction

With `background_compaction = true` in `control.toml` (default off), the
control plane that ran a turn goes on, once the thread is idle, to build
the summaries the next turn would otherwise wait for.

- **Same calls, same rules.** It makes the compressor calls inline
  compaction would: each in the ledger, against the thread's budget, with
  provenance.
- **A turn always wins.** A summary is stored only while the thread is
  still idle and its memory unchanged. A message that arrives first wins:
  the background result is dropped (and still billed), and the turn builds
  its own.
- **The cost.** It can spend a call on a message no later turn needs.
- **Crashes.** A background call whose control plane stopped is settled by
  recovery after the compressor's timeout plus one lease.

Measured and red-proven in
[background-compaction-2026-10-20](../verification/background-compaction-2026-10-20/README.md).

## Switching models: successor threads

A thread's model is pinned with its provider binding and never changes. To
continue on another model, the person who started the thread asks for a
successor, between turns:

```text
POST /api/v1/threads/{id}/successor
{"model": "careful", "message": "go on"}
```

It answers `201` with the new thread, whose first turn is starting.

- **The memory moves with it.** The successor starts with a copy of the
  log, the summaries and the view, so the new model sees what the old one
  would have seen. The copy is refused if the log does not match the
  journal.
- **Both journals record it.** The successor's `thread.created` carries
  `predecessor`: the thread, its model, the journal seq the memory was copied
  through, the message count and the log's digest. The predecessor gets
  `thread.succeeded`. The audit record (`thread.create`) names both.
- **Same bounds.** The successor gets the same person, machine, working
  directory, mode and verify check. Its usage counts against the
  predecessor's budget, as a subagent's counts against its parent's.
- **Reversible.** The predecessor keeps its model. A message there carries
  on with it. A successor of the successor carries everything forward.
- **Who can't.** The agent has no tool for it, and nobody can switch a
  subagent, a teammate's thread or a native-provider thread.

`check` follows the chain: a successor's expected log is each predecessor's
log as of its `through_seq`, then the successor's own turns. Measured and
red-proven in
[thread-successors-2026-10-20](../verification/thread-successors-2026-10-20/README.md).

## Checking a thread

```bash
hearth-control thread memory check 6f1c…
```

It prints a report and fails unless the memory matches the journal. The check
only reads, in one snapshot. The report fields:

| Field | Meaning |
| --- | --- |
| `expected`, `stored` | messages the journal implies, and messages the log holds |
| `differing` | log positions whose kind or text differ from the journal |
| `retimed` | positions that match but for their time (logs written before times came from the journal; not a failure) |
| `mismatched` | summaries `(level, index)` that no longer match their digest: their sources or their line changed |
| `unrecorded` | summaries stored without provenance |
| `skipped` | why the thread was not checked (a thread that cannot run) |

## Restoring a log from the journal

The tables refuse updates, deletes and truncation. Rows can still be lost:

- after a partial restore;
- by someone with the owner's rights who disables the triggers.

To put the missing messages back from the journal:

```bash
hearth-control thread memory restore 6f1c…
```

- **Who.** The local admin only. The restore is audited
  (`thread.memory_repair`, with the number restored).
- **When it refuses.** It runs only when the log is a prefix of what the
  journal implies. A log whose text differs from the journal is refused, so
  nothing is written over evidence. Investigate a refusal with `check`.
- **What it keeps.** Summaries and the view stay. Their digests then show
  whether the restored messages are the ones they were made from.
- **What it never touches.** The journal.

Run `check` afterwards. A summary reported as `mismatched` after a restore
was made from text that the journal does not hold.

## Prompt caching: what is measured

Measured by `tests/optchat_journal.rs`, M1, with scripted models.

- **The view's lines are a stable prefix.** Each turn's view starts with the
  previous turn's lines, until the view folds to stay in its budget.
- **The view is sent in fixed blocks.** With `prompt_cache` on, the view
  goes in blocks of 4 lines, and the last whole block carries a cache
  breakpoint. The other two breakpoints are the system text and tools, and
  the tail. A provider that caches at block boundaries (Anthropic) can
  therefore read every whole block the previous turn sent.
  - Measured: every turn that kept its view reused the previous turn's view
    blocks.
  - Not cached: the last partial block and the new message.
- **After a fold.** The view changes and reuse starts over.
- **OpenAI.** It caches token prefixes, so the blocks change nothing there.
- **Measured on a real engine.** llama.cpp caches token prefixes too. Over
  6 turns of a real thread, after the first turn, about 96% of each turn's
  prompt was served from its cache (M3,
  [optchat-journal](../verification/optchat-journal-2026-10-20/README.md)).
- **Not measured.** Within a turn, tool steps append blocks after the tail
  marker, which holds by construction only. No hosted provider (Anthropic,
  OpenAI) has been measured: that needs a key.
