# Partial text on reconnect (2026-10-21)

**The gap.** Replies stream as `delta` events, which are never stored; only
the finished reply is. A client that reconnected mid-reply saw only what
streamed after it came back, so the reply's beginning was lost until it was
stored. The idea comes from Vercel's `durable-harness`, whose streams can be
reconnected.

**An older race** came to light while building this.

- **What happened.** A client reconnecting just as a reply was stored
  could get that reply's stored message first, from the database, and then
  late deltas from the live channel.
- **The effect.** Those deltas were appended after the stored message, so
  the reply's tail showed again as streaming text.

## Change

- **Server** (`threads/mod.rs`, `http.rs`):
  - **The reply so far, per thread.** While publishing, Hearth keeps each
    thread's reply-so-far: its text, owner, and the last stored event before
    it began. One lock covers this record and the publish. `subscribe_streaming` takes its
    snapshot under that lock, so each delta lands either in the snapshot or
    in the live receiver, never both.
  - **When it resets.** An event that ends a reply (`assistant.message` or
    `turn.*`) clears it. So does another run's owner starting to stream.
  - **On connecting mid-reply,** the SSE handler sends one `partial`
    `{text}` event after the stored events.
  - **Stale text is dropped.** A delta, or a snapshot, that streamed before
    a reply-ending event the client already has is never sent. This also
    fixes the older race.
  - **Unchanged:**
    - the existing owner check (`delta_current`);
    - the public `subscribe`, which keeps its signature for other callers;
    - deltas still go only to viewers on the instance running the turn
      (the relay sends stored events only).
- **Console** (`useThreadEvents.ts`, `threads.ts`): `partial` replaces the
  streamed text (`setStreaming`), and `delta` still adds to it. An older
  console simply ignores `partial`.

## Tests

- **`tests/threads.rs`.** It gets a small SSE reader, `Stream`, and `sse()`
  now uses it.
  - **`a_client_that_reconnects_mid_reply_gets_the_reply_so_far`:**
    - a client follows the thread until the first delta, then drops;
    - it reconnects after its last stored event;
    - it gets exactly one `partial`, before any delta;
    - partial plus later deltas equals the stored reply exactly, with no
      gap and no repeat.
  - **`the_reply_so_far_holds_only_the_reply_in_progress`:**
    - one turn, two replies: the first carries a `date` call, so one run
      streams both;
    - the reconnect happens mid second reply;
    - what the client shows is exactly the second reply.
- **`web/console/tests/thread-connection.test.tsx`:**
  `shows the whole reply after reconnecting mid-reply, without a gap or a
  repeat`. The client has "Hel", goes offline, reconnects, gets the partial
  "Hello wor" and a delta "ld", and shows "Hello world".

**Green, aarch64 `fcnest`:**

- `threads` 20/20;
- `p0_access` 7/7, including `sse_discards_deltas_from_a_replaced_run_generation`;
- `thread_relay` 3/3;
- the console, 203 tests in 26 files.

`provider_runtime` and `provider_sessions` compiled, but ran 0 tests: they
sit behind a feature flag. That is not evidence that they pass.

### Red proofs: 4/4, after one test was strengthened

| Mutant | Caught by |
|---|---|
| `no-partial`: no snapshot sent | `a_client_that_reconnects_mid_reply_gets_the_reply_so_far` |
| `reply-text-kept`: the reply-so-far is not cleared when a reply ends | `the_reply_so_far_holds_only_the_reply_in_progress`: the second reply's deltas were then dropped as stale, and the test stalled |
| `partial-appends`: the console appends the partial instead of replacing | the console test (showed "HelHello world") |
| `partial-ignored`: the console has no `partial` listener | the console test |

**The first run of `reply-text-kept` survived** (`mutants.json`).

- **Why.** The test then streamed its two replies in two turns. Each turn's
  new run owner reset the reply-so-far anyway, hiding the missing reset at
  the reply's end.
- **The fix.** The test now streams both replies in one turn. The mutant
  turned red on the re-run (`mutants-reply-text-kept-rerun.json`,
  `mutant-logs/reply-text-kept.txt`).

## Not covered

- **The older race (late deltas after a stored reply).** It is fixed by the
  `after < ended` rule, but there is no deterministic test: it needs a
  publish to land between `subscribe` and the database read.
- **A viewer on another instance.** It still gets no deltas and no
  partial, as before.
- **A real browser over a dropped network.** Only the reducer and hook
  were tested with a fake `EventSource`.
