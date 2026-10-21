# The VM sync no longer serves a mutant's build (2026-10-20)

**The trap.** The mutation red proofs (`docs/verification/*/run_mutants.py`)
edit a file in fcnest's copy of the tree, build, and put the file back.
`scripts/lima-dev.sh sync` then replaced the VM copy from a tar stream, so
every file took the Mac's modification time. A put-back file's time was then
older than the mutant's build, and cargo, which rebuilds by file time, kept
using the mutant.

It struck three times on 2026-10-20:

- A role-suite run failed `provider_stops::a_wholly_filtered_reply_fails_the_turn`.
- An SSE property "failed" with the `one-frame-per-chunk` mutant's exact
  behavior.
- A provider-registry build used a mutant (this check's own first run).

The workaround each time was to `touch` the edited files in the VM.

## Fix (`scripts/lima-dev.sh`, `sync`)

The tar stream is unpacked into `~/hearth.new` as before, then merged into
`~/hearth` by content:

```text
rsync -rlpc --delete --exclude=/web/console/node_modules ~/hearth.new/ ~/hearth/
```

- **Unchanged content** (`--checksum`, no `--times`) is not rewritten, so it
  keeps the time the VM gave it. A file a mutant run put back keeps the time
  of its restore, newer than the mutant's build, and is rebuilt.
- **Changed content** is written now, so a file left mutated by a crashed run
  is rebuilt too. Keeping the Mac's time there would also have been stale.
- **Files deleted on the Mac** disappear (`--delete`). The VM's own
  `web/console/node_modules` stays, as before.

**Speed.** Three syncs of the real tree (1,613 files, 41 MB):

- before: 0.85–1.73 s;
- after: 0.95–1.24 s.

**One-time step.** A build that was already stale before the fix stays
stale until its file is touched once. The first run of the check after the
fix found exactly that, from its own run before the fix.

## Check and red proof

`scripts/check-lima-sync-rebuilds.sh` plays a mutant runner on a small crate:

1. Sync, then pass `hearth-provider-registry`'s round-trip test.
2. In the VM copy, mutate the binding decoder so it refuses everything. The
   test fails.
3. Put the file back, as `run_mutants.py` does.
4. Sync again and run the test.

A failing test at the end means the mutant's build was used (exit 1).

| Run | Result |
|---|---|
| before the fix | `STALE: after the sync, the mutant's build was used for a file that was put back`, exit 1 |
| after the fix, twice | `rebuilt: after the sync the build matches the source`, exit 0 (6.2 s, 4.8 s) |
| `red_proof.sh` | `{"mutant_exit": 1, "real_exit": 0, "red": true, "green": true}` |

**`red_proof.sh`** gives the sync back the Mac's times with `rsync -rlpt`
(keep times, compare by size and time), which reproduces the old
semantics. It expects `STALE`, then puts the real sync back, touches the
file the proof left stale, and expects `rebuilt`.

It does not swap the old tar replacement back in: that would delete the
VM's `node_modules`, and reinstalling them needs downloads.

## Not covered

- **A build made in the VM from content the Mac never had,** with the VM
  file then edited back to the Mac's content without a new time. Only a
  runner that preserves times could do that; the runners here rewrite
  files.
- **Files outside the working tree** (`~/hearth-target`, the cargo
  registry) are not synced, so not affected.
