# Hashline edits: anchored `read_file`, anchor form of `edit_file`

Status: implemented in the working tree of `slice-2/control-plane`
(uncommitted, 2026-10-29) against the `6b4a5a0` draft. Choices 1, 2(a), 3, 4
and 5 are in force, and the owner's 2026-10-29 decision on a missing anchor is
recorded in `edit_file`'s anchor form below. One of the five red proofs exists
(`tests/mutations/hashline-rejects-changed-lines/`); the other four are still
owed, so "Done means" below is not met.

## Why

`edit_file` replaces one exact piece of text: `old` must appear exactly once.
That breaks in three ways.

- **The text drifted.** Whitespace, a reflowed comment or a nearby edit means
  `old` no longer appears (`edit_no_match`), and the agent re-reads and
  re-copies.
- **The text repeats.** A short `old` matches twice (`edit_many_matches`), so
  the agent pads it with context until it is unique. The longer `old` gets,
  the more likely it drifts.
- **Nothing ties the edit to what the agent read.** `edit_file` checks the
  file's SHA-256 between its *own* read and its write, so two edits can't
  silently overwrite each other (A03, `tests/file_edits.rs`). It doesn't check
  that the file still says what the agent saw when it called `read_file`. If
  `old` is still unique, the edit goes through even when the lines around it
  changed underneath.

A hashline edit names lines by `number:hash` from the agent's last read, and
the tool refuses if any named line no longer has that hash. The agent copies
anchors instead of text, and an edit can only land on the lines the agent saw.

## What the code allows today

Each fact below was read from source on `6b4a5a0`.

- **The tools.** `read_file`, `write_file` and `edit_file` are specs in
  `crates/hearth-control/src/tools.rs` (around line 486). Their bodies are
  `read_file`, `write_raw` and `edit_file` (around lines 1475–1700). They run
  over SSH as the person (`MachineCommand::run`).
- **Reads are capped mid-text.** `read_file` returns
  `hearth_optchat::cap_text(&text, RESULT_CHARS)` with `RESULT_CHARS = 30_000`.
  `cap_text` keeps a head and a tail by character count, so the cut can land
  in the middle of a line. Files over 2 MiB (`FILE_BYTES`) are refused.
- **Edits are already atomic against other Hearth writes.** `edit_file` reads
  the file, computes the new text in the control plane and calls `write_raw`
  with `expected = sha256(what it read)`. `write_raw` checks that hash and
  renames under `flock` on the directory. An anchored edit reuses this path
  as it is: check the anchors against the bytes `edit_file` just read, then
  write with the same `expected`.
- **Friction kinds.** Failed edits report `edit_no_match` /
  `edit_many_matches` as `Friction` (`papercuts.rs` lists kinds in a doc
  comment).
- **Other readers of these tool names** only look at `path` or the tool name:
  `ahp_host/project.rs:540`, `threads/changes.rs:24`,
  `threads/restore.rs:99` (`DISK_ONLY`), `web/console/src/threads.ts:130,141,571`.
- **Provider schemas aren't strict** (`provider-http/src/responses.rs:141`,
  `"strict": false`), so `edit_file` can have optional `old` and `anchors`
  with the "exactly one" rule checked at runtime.

### The compaction claim doesn't hold for Hearth

The hashline detector exists, but Hearth's live agent never runs it.

- `hashline_anchor_pattern` (`crates/agent/context/src/semantic_quality.rs:288`)
  matches `^\d+:[0-9a-f]{4,64}(?:\s|$)` on a trimmed line. `HashlineAnchor` is
  one of `CRITICAL_MARKERS` and is in `default_pinned_sink_kinds`
  (`manager.rs:111`).
- That crate is the Company OS context crate, lifted on 2026-10-17
  (`crates/agent/PROVENANCE.md`). Only `hearth-agent-transport`'s executor
  uses it. `hearth-control` uses a few transport types and never builds a
  `ContextManager`.
- Hearth's live compaction is OptChat: `threads/compaction.rs`, `memory.rs`
  and `hearth-optchat` write model-made summaries of the memory log. Nothing
  there pins anchors. Old `read_file` results get summarized like any other
  tool output.
- **Wiring the detector in would be harmful.** It makes every anchored line a
  critical marker. One 2,000-line read would add 2,000 critical markers, and
  the gate would fail every compaction that didn't repeat them all.

**Consequence for the design.** We don't need anchors to survive compaction,
and we shouldn't try to keep them. An anchor from a summarized read is stale
or gone. Either way the edit is refused and the agent gets fresh anchors back,
so fail-closed covers it. The plan doesn't touch either compaction path.

**One constraint carries over:** the format should still match the
detector's pattern, in case the context crate is ever wired in. In that
pattern the hash is followed by whitespace or the end of the line, so
`N:hash|text` doesn't match. `N:hash text` does.

## Design

### Anchor format

`read_file` returns one line per file line:

```text
1:3f9c1e use std::io;
2:e3b0c4
3:9a1f07 fn main() {
```

- `N` is the line number, counting from 1. Lines are split on `\n`. A `\r`
  before the `\n` belongs to the line's bytes, so CRLF files hash consistently
  and come back unchanged.
- `hash` is the first 6 hex characters of the SHA-256 of the line's bytes,
  without the `\n` (Choice 1).
- Then one space, then the line exactly as it is in the file. An empty line is
  just `N:hash`. Leading whitespace comes after the separator, so indentation
  is never ambiguous.
- If the file doesn't end with `\n`, a final line `[no newline at end of file]`
  follows, which the detector can't mistake for an anchor.

There is no plain mode for the agent: every read is anchored (Choice 4).

### Long files

`cap_text` is replaced, for `read_file` only, by a whole-line cap. Lines are
kept from the head and the tail until `RESULT_CHARS` is reached. The gap is
replaced by `[lines 812–1904 cut; read them with start_line/end_line]`. No
anchor is ever cut in half. Today the cut can turn `12:a3f9c1 foo` into
`2:a3f9c1 foo`, which would look like a valid anchor for the wrong line.

Anchors make a read about 10 characters longer per line, so more files will
hit the cap. Choice 3 adds `start_line` / `end_line` to `read_file` so the
middle of a long file can still be read, and edited by anchor.

### `edit_file`, anchor form

```json
{"path": "src/main.rs", "anchors": ["12:a3f9c1", "13:07be22"], "new": "…"}
```

- Give exactly one of `old` or `anchors`. Giving both is an argument error
  and nothing is read. Giving neither, or an empty `anchors`, writes nothing
  and returns a fresh bounded read of the file, so the next edit names lines
  from current bytes rather than from compacted memory (owner decision,
  2026-10-29: an anchored edit must follow a fresh read, or trigger one).
- `anchors` must be contiguous and ascending (12, 13, 14…), with at most a
  set number of lines (Choice 2). **Every listed line's hash is checked**,
  not just the first and last, so a change anywhere in the replaced block is
  refused.
- The listed lines (and their line endings) are replaced by `new`.
  - If `new` is empty, the lines are deleted.
  - If the last replaced line ended with a newline and `new` doesn't, one is
    added, so an edit can't accidentally join two lines.
  - To insert after a line, list that line and repeat it at the start of
    `new`.
- **Refusal.** If a line number is past the end of the file or a hash doesn't
  match, the edit fails with friction kind `edit_stale_anchor`. Nothing is
  written. The result shows the current anchored lines from 5 above to 5 below
  the requested range, so the agent can retry without a full re-read.
- **Success** returns `edited <path>` plus the anchored lines of the edited
  region, from 2 above to 2 below. Lines below the edit have moved if the line
  count changed. Their old anchors now point at the wrong number, so using one
  is refused, which is the intended fail-closed behavior.
- The write goes through `write_raw` with `expected` set, exactly as the `old`
  form does. The A03 concurrency guarantee is unchanged.

The `old` form stays as it is (Choice 5). `write_file` doesn't change.

### Code shape

Add a pure workspace crate, `crates/hearth-hashline`, with no I/O. It is a
crate rather than a `hearth-control` module so its unit and property tests and
the fuzz target build without the control plane:

- `Anchor`: a validated line number (`NonZeroUsize`) plus `LineHash([u8; 3])`,
  parsed with `FromStr` at the boundary. Bad input never reaches `apply`.
- `render(text, range, cap) -> Result<String, String>` for `read_file`,
  including the whole-line cap.
- `apply(text, &AnchorRange, new) -> Result<Applied, Stale>`, where `Applied`
  carries the new text and the anchored region, and `Stale` holds the window
  of current lines. `AnchorRange::new` rejects an empty, non-contiguous,
  reversed or over-`MAX_ANCHORS` list, so `apply` never sees one.

`tools.rs` calls these from `read_file` and `edit_file`, and updates the two
spec descriptions so the model knows the format.

## Choices

1. **Hash length.** 6 hex characters (24 bits). Recommended: if one line's
   content changes, there is about a 1 in 16.7 million chance the hash still
   matches. 4 characters is the detector's minimum (1 in 65,536) and saves 2
   characters per line. 8 characters costs 2 more per line for a margin
   nobody needs.
2. **How multi-line edits are checked.**
   - **(a) `anchors` lists every replaced line (recommended).** Every line is
     checked and the edit is fully fail-closed. It costs about 10 characters
     per replaced line, still less than an `old` block of those same lines.
     Cap it at 200 lines per edit; bigger rewrites use `write_file`.
   - **(b) `anchor` + `end`.** Shorter, but a change between the two ends goes
     undetected.
   - **(c) Single line only.** Simplest, but deleting a block takes one call
     per line.
3. **`start_line` / `end_line` on `read_file`.** Recommended: yes. Without
   them, the middle of a file over about 27k characters can't be anchored at
   all. The alternative is to leave long files to `old` edits and shell
   `sed`.
4. **Plain mode.** Recommended: none for the agent. In the console, show the
   anchored result as it is in this slice, and strip anchors for display later
   if people find them noisy (`threads.ts` renders the result text).
5. **Keep the `old` form.** Recommended: yes. It still suits edits that are
   easier to describe as text (renaming one call site) and keeps existing
   transcripts and evals valid (`tests/edit_records.rs` uses it).

## Tests

All of these are new except where marked. Unit and property tests go in the
`hashline` module; integration tests use the real-sshd harness in
`tests/file_edits.rs` / `tests/edit_records.rs`.

1. **Rendering (expect test).** A small file with an empty line, a CRLF line,
   leading tabs and no final newline renders to a checked-in expectation.
2. **Round trip (proptest).**
   - Stripping the anchors from `render(t)` gives back `t`.
   - Every rendered line's anchor parses and matches the detector's pattern.
     That's a copy of the regex in the test, so the format can't drift from
     the context crate without a red test.
3. **Unchanged lines apply (proptest).** Re-applying any range of rendered
   anchors with the same content gives back the same text.
4. **Any changed line refuses (proptest).** Change one line inside the range:
   `apply` returns `Stale`, and its window shows the new line.
5. **A moved line refuses.** Insert a line above the target, then edit with
   the old anchor. The content still exists one line lower, and the edit is
   refused.
6. **Stale anchor over SSH.** `read_file`, then `write_file` changes the
   target line, then an anchored `edit_file` with the old anchor. Check:
   - the friction kind is `edit_stale_anchor`
   - the file's SHA-256 is unchanged
   - the result shows the current anchors
   - no `FileChange` is recorded
7. **Anchored edit over SSH.** `read_file`, then an anchored edit. Check that
   the file has the expected bytes and the `FileChange` has before and after
   hashes, as `writes_and_edits_record_the_file_before_and_after` does today.
8. **Arguments.** Both `old` and `anchors`, a malformed anchor or a
   non-contiguous list are each an argument error, and the file isn't read.
   Neither, or an empty `anchors`, writes nothing and returns a fresh bounded
   read (owner decision 2026-10-29).
9. **Whole-line cap.** Read a file over `RESULT_CHARS`. Every line in the
   output parses as an anchor and matches the file, the gap marker names the
   right line range, and `start_line`/`end_line` reach the cut lines
   (Choice 3).
10. **Unchanged.**
    - `tests/file_edits.rs` (A03 concurrency, `old` form) and
      `tests/edit_records.rs` pass unmodified.
    - Add one A03 run with anchored editors: of 8 concurrent anchored edits on
      the same line, exactly one lands.
11. **Fuzz.** New `fuzz/fuzz_targets/hashline.rs`: parse arbitrary anchor
    lists and `apply` them to arbitrary text. It must never panic, and
    whatever `apply` returns must agree with a simple reference model
    (splitting into lines, comparing hashes and splicing).

The paste asked for "compaction preserves the anchors `read_file` emits".
That's replaced by test 2's format pin. Hearth's live compaction never
preserved anchors, and trying to would break it (see above).

## Red proofs

Each one runs in an isolated scratch copy, not the shared checkout, and is
recorded in `docs/verification/hashline-edits-<date>.md` with the exact
commands and the number of tests selected.

| Mutation in `hashline::apply` or `read_file` | Must go red |
|---|---|
| Skip the hash comparison | 4, 6 |
| Find the line by hash anywhere, ignoring the line number | 5 |
| Check only the first and last anchors | 4 (a change inside the range) |
| Keep `cap_text` instead of the whole-line cap | 9 |
| Drop the `expected` hash from the anchored write | 10 (anchored A03) |

Present today: only the first row,
`tests/mutations/hashline-rejects-changed-lines/` (verified red on a
byte-identical copy of `lib.rs`: the clean copy passes, the patched one fails
with ``called `Result::unwrap_err()` on an `Ok` value``). The other four rows
are owed and are what a verification record must show.

## Out of scope

- No new tool, and no diff or patch format.
- No change to authority, the journal, UIDs, approval rules or replay classes.
  `read_file` stays `Replay::Safe`, and `edit_file` stays `Replay::Never`.
- No change to OptChat compaction or the lifted context crate.
- Agents running their own tools over ACP (omp, Codex) are unaffected.

## Slice and verification

One slice, on a branch off `slice-2/control-plane`:

1. Add the `hashline` module and tests 1–5 and 11.
2. Wire `read_file` (format, cap, range) and `edit_file`, and update the two
   descriptions.
3. Add tests 6–10 and run the existing `file_edits` / `edit_records` suites.
4. Run the red proofs, then strict clippy for `hearth-control`.

Done means:
- every test above is green, each with a nonzero selected count
- every red proof is recorded
- the existing edit tests pass unchanged
- one live thread on the deployed instance edits a file by anchor. That check
  is optional and happens only after deploy, which this plan doesn't include.
