# OptChat on the thread journal: a narrow spike

Date: 2026-10-20.

**Status.** F1 to F6 and M1 pass, each new guard with a red proof (evidence:
[optchat-journal-2026-10-20](../verification/optchat-journal-2026-10-20/README.md)).
The real-stack gate is still open, and so is a real provider's cache
measurement (below).
No continuous-workspace UX has started.

## Why

UniiChat and omp-optchat are evidence for the memory and UX layer. Hearth
takes these ideas:

- the conversation is owned by the server;
- machines are execution resources;
- scopes run from a person to projects, durable threads and scoped
  machines.

Hearth keeps:

- PostgreSQL and the journal rules as the authority;
- Firecracker/ZFS machines;
- per-person certificates;
- "uncertain = never re-run".

The "continuous workspace" UX is built only after this spike is green, and
after the real-stack gate (KVM + ZFS + x86_64 smoke), which stays open.

What the two repositories showed (read, not run; findings in the session
notes):

- **Storage.** Both store the binary tree as guest-local JSON lines, with
  nodes of `{l, i, text, size}` and no record of which model, prompt or
  input made a summary.
- **Recovery testing.** omp-optchat kills real processes in its crash tests
  (27 cases). UniiChat has no storage-crash test that we found.
- **Cache figures.** omp-optchat's own cache-read figures are small samples.
  When the history fits, they were lower than plain OMP's. Cache savings are
  therefore measured here, not assumed.
- **Licences.** omp-optchat and oh-my-lisp have no licence, so no code is
  taken from them. Hearth's tree was ported from Company OS earlier (MIT).

## Scope

1. **The memory log is a function of the journal.**
   - A turn's entries come from journal events alone (`turn_entries`): the
     message at its own time, then what the agent said, each tool result
     (uncertain ones included) and each failed check.
   - The runtime appends with that function. `rebuild_entries` replays the
     journal through it.
   - A turn that leaves no memory (a thread that cannot run) says so in its
     end event (`"memory": false`).
2. **Provenance on every summary (migration 32).**
   - A digest of the summary's place, its sources (a leaf's message, or its
     two children's lines) and its line.
   - The model call that made it, and the compressor prompt digest.
   - Rows from before the migration keep NULLs.
3. **Operator check and restore.**
   - `check_memory` compares the log with the journal, and every summary
     with its digest, in one read-only snapshot.
   - `restore_memory_log` puts back missing messages from the journal. It
     refuses when the log is not a prefix of what the journal implies.
   - Neither ever writes the journal. A summary never changes authorization,
     grants or tool outcomes: it is derived, insert-only and checked.

## Acceptance (each needs a test, and each new guard a red proof)

| # | Case | Pass condition |
|---|---|---|
| F1 | Journal authority | After turns with tools, a failed turn and summaries, `check_memory` is ok with no retimed rows. RED: the runtime's old `now()` times, or the pre-transaction event list. |
| F2 | Concurrent writers | Every check that runs alongside turns is ok. Two instances recovering together resume a turn once. The existing two-client conflict test stays green. |
| F3 | Control-plane restart | A real OS process holding the run is SIGKILLed during a summary. A fresh instance recovers, after the lease, exactly once. The abandoned call is recorded, and the journal prefix is unchanged. The memory check is ok. |
| F4 | Interrupted model call | The same with the kill during the main model call. The turn completes once, the person's message is in memory once, and no tool is re-run. |
| F5 | Machine stop/start | The thread answers while its machine is stopped and after it starts again. The memory is unchanged, the check is ok, and each request's history prefix is the previous one's. FakeRpc level only: no real guest. |
| F6 | Recoverable after summarization | Log rows lost after summarization are restored from the journal, byte for byte. The summaries' digests then verify, and zoom returns every original message. A tampered summary or message is reported. RED: a digest that leaves out the line. |
| M1 | Measurement | Per turn: request bytes, the bytes shared with the previous request, compressor calls, and input and output bytes. Scripted models only, so this measures prefix stability, not provider cache savings. |

## Found by measuring

M1 showed that each view starts with the previous view's lines, but the
request carried the view and the person's message in one block that changes
every turn. A provider that caches at block boundaries therefore reused only
the system text across turns.

1. Done: the view is sent in fixed 4-line blocks, with a breakpoint on the
   last whole block.
2. Done: M1 measures block-boundary reuse. Every turn that kept its view
   reused the previous view's blocks: 53,678 of 79,788 bytes cacheable,
   against 44,436 before.
3. Open, before any savings claim: measure a real provider's reported cache
   reads.

## After the spike

- **Background compaction.** Built after F1 to F6 were green, as an opt-in
  measured against the same rules: no lease, a turn always wins, settled on
  restart. M2 shows no waits and one extra call in the best case
  ([evidence](../verification/background-compaction-2026-10-20/README.md)).

## Not in this spike
- A real guest stop/start, a real provider's cache figures, and the
  real-stack gate.
- Any continuous-workspace UI.
