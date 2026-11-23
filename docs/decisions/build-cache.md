# Build cache: decision log

What was decided while building [the plan](../plans/build-cache.md), and what evidence each
decision has. Most recent last. "Not run" means exactly that: the code exists and the check
has not happened.

## 2026-11-05

**The checking core of piece 2 came first, ahead of the plan's order.** The owner asked to
start. Pieces 0 and 1 were blocked: #13 is an open draft, and the builder has no destination
(B-2). `crates/hearth-nix-cache` needs neither, and touches #13 only by adding a workspace
member. No owner decision B-1 to B-6 was taken by doing this.

**Only uncompressed NARs.** A signature covers the hash of the uncompressed NAR, so this
checks it directly, with no decompressor running over unverified bytes. A dataset can
compress them. Cost: a publication must be copied with `compression=none`.

**A publication is the exact closure of roots the caller names.** A signature cannot say
which build a path belongs to: a team's key signs everything its builder builds. Without
roots, a build's code could stage nothing, a subset, or another build's outputs, and all of
it would verify. Cost: every publication holds its whole closure, shared dependencies
included (see Open).

**Clients only ever get metadata rendered from verified fields.** No signature covers
`nix-cache-info`, `Deriver` or `CA`, and stock Nix acts on them. So `Publication::write_view`
writes a constant `nix-cache-info` and rendered narinfos, and the builder's own files are
never published. This came from the security review below. Reproduced on Nix 2.35.2 first:

| In the staged directory | Stock Nix, raw | Stock Nix, served |
|---|---|---|
| `Priority: ` empty | refused, `stoi: no conversion` | accepted |
| `Priority: 99999999999` | refused, `stoi: out of range` | accepted |
| `CA: hello` | refused, not a content address | accepted |
| `CA: fixed:r:sha256:<other>` | refused, `ca hash mismatch` | accepted |
| `CA: text:sha256:<x>` on a self-referencing path | refused, the process stops on an assertion in `path-info.cc` | accepted |

**Dropping `CA` and `Deriver` has a cost.** A client records the path with no content
address, so it always needs a trusted signature for that path. By reading Nix's source, not
by running it: experimental `builtins.fetchClosure` on such a path fails with "is
input-addressed"; a guest re-uploading a substituted source to a builder that lacks it needs
that builder to trust the team's key; and from memory, unverified, `nix-store -qd`,
`nix log <output>` and `keep-outputs` lose the deriver. Plain substitution works: `nix copy`
accepted the served fixture, which includes a real content-addressed path. The alternative
is to keep a `CA` only after recomputing it against the path and NAR.

**Every path needs a signature, content-addressed ones included, so a publication must be
signed when it is copied.** Stock Nix exempts content-addressed paths, and `secret-key-files`
signs only locally built ones, so a closure signed only at build time leaves sources and
`.drv` files unsigned, and this refuses it. The publishing step must therefore run
`nix copy --to 'file://DIR?compression=none&secret-key=KEY'` on the builder, where the key
already lives. **This changes what `nix-grpc-builds.md` section 7 describes and is not yet
tried on a builder.**

**Stricter than Nix in three more places, each on purpose.** A NAR with bytes appended and a
stray file are both refused, though stock Nix 2.35.2 accepts them; presumably it stops reading at the end
of the archive, which was not checked in its source. An empty `nix-cache-info` is refused, though Nix tolerates one, because Nix
always writes `StoreDir`.

**A malformed or foreign signature does not refuse a path.** Nix ignores them, and refusing
would let anyone's signature block a path. They are never served.

**`nix copy` leaves empty `log` and `build-trace-v2` directories.** These are accepted only
while empty and never served. A first version refused every real cache over this. Git cannot
hold an empty directory, so the tests recreate them: a fixture alone would have hidden it.

## 2026-11-23

**The owner kept both of this PR's choices.**

- **Every path is signed at copy time, content-addressed ones included.** `nix-grpc-builds.md` section 7 now says a publication is signed again when it is copied. That step has still not run on a builder.
- **`CA` and `Deriver` stay dropped.** Clients record these paths with no content address. Experimental `builtins.fetchClosure` on them will not work, and plain substitution does. Recomputing a `CA` before publishing it stays possible later, but nothing builds it now.

Neither touches owner decisions B-1 to B-6.

## Evidence

Run on 2026-11-05 on the Mac, natively, from a copy outside `$HOME`. **Nothing here has run
on Linux or on a real host**, and Hearth's deployed hosts are Linux.

| Check | Result |
|---|---|
| Tests, `hearth-nix-cache` | 82 passed: 57 refusals, 11 properties, 10 answers, 4 real Nix |
| `cargo clippy --all-targets -D warnings`, `cargo fmt --check` | Clean |
| Fixture | Written by real Nix 2.35.2, aarch64-darwin, not by this crate |
| `scripts/nix-cache-differential.py` | 21 of 21 cases as pinned. Whatever the crate accepted, stock Nix accepted as served |
| Red proofs, `tests/mutations/build-cache-*` | 42 of 42 caught, each passing clean and failing with its defect |
| Fuzz, `nix_cache` target | 47,421,712 runs in 301 s, no crash, seeded with real narinfos |
| Full `scripts/gate-build-cache.sh` | Not run as a script: it needs a commit, and its steps ran one by one |
| Linux, Lima, `scripts/lima-dev.sh` | Not run: `fcnest` was in use by another session |
| The dataset, Postgres rows, reader, guest, a builder | Not built |

The proofs ran in a throwaway git repository in a scratch directory, because the driver will
not patch uncommitted files and nothing here is committed yet.

**A security review on 2026-11-05 found what the tests had missed, twice.** The first pass
found no way to accept another team's signature or to serve bytes other than the signed NAR.
It did find the unbound publication, the unsigned metadata above, and that two proofs went red
for the wrong reason. The re-review found that the fix had made a verified directory unsafe
to publish as files, which is why `write_view` exists, and that five more proofs were weak.
Both were reading only. **The second round of fixes, including `write_view`, has not been
reviewed again.** Proofs only cover the defects they were written for.

## Open

- **The publish step.** `write_view` writes a directory; moving it into a dataset, the Postgres
  rows and the journal entry do not exist.
- **Reads while something is changing.** `verify_staged` opens by path, so a parent directory
  swapped during the call is not noticed. `write_view` rechecks each NAR as it copies, but its
  source path has the same limit. The caller must keep the staged directory immutable. An
  `openat` walk from a directory handle would remove this.
- **A reader's restart.** `Publication` lives in memory and only `verify_staged` builds one,
  which rereads every NAR. Piece 3 needs a way to reload a view, rechecking signatures without
  rehashing, or to store what a narinfo needs in Postgres.
- **More than one publication per team.** A view holds one closure, so shared dependencies are
  copied and hashed for each build, and a hard link between views is refused. Piece 3 must
  decide how views combine and how a reader looks across them.
- **A rebuilt path.** Roots name store paths, not NAR hashes. If a build is not reproducible, an
  older signed NAR of the same path passes. The caller could compare against the hash the
  builder recorded.
- **A reader's safe open.** `open_regular` is private, and `Answer::Nar` says only which NAR.
- **`signed_by` is a key name**, not a team, so two teams using one name look alike in a log.
- **Guards with a test but no proof, or neither.** Invariant 6 is not met. No test: `MAX_ENTRIES`,
  non-UTF-8 names (APFS refuses to create one), `O_NONBLOCK`, `metadata.is_file()` after open,
  `trusted.dedup()`. A test but no proof: `O_NOFOLLOW` alone (only a race shows it), `.take` in
  `check_nar`, the listing type checks, the missing-NAR check, the narinfo size limit, the
  `sha256:` prefix, `from_full`, name length and characters, the hash alphabet, and `Request`
  validation beyond the query string. The answer proof covers NARs, not narinfos.
- **Fuzzing stops at parsing.** The target does not reach `verify_staged`, `render` or `answer`,
  and the gate does not run it.
