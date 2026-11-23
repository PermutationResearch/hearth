# Build cache and remote builds

**Status:** proposed, 2026-11-05, and being built. The owner asked to start. Only the
checking core of piece 2 exists, as `crates/hearth-nix-cache`; the owner decisions below
are still open. What has run and what has not is in
[the decision log](../decisions/build-cache.md), which is the place to look before
believing any "done" here. Hearth facts were read at `5777d1dd` (PR #13). External
protocol facts were read on 2026-11-05 at each project's default branch; see
[Sources](#sources).

**The shape, in one sentence:** make Nix the first cache, per team, on the builder
[`nix-grpc-builds.md`](nix-grpc-builds.md) already chose; add a read path stock Nix
can use from a guest without a credential; measure warm fork; and build REAPI, with
remote execution in the same piece, only when a real repository needs it.

## Where this came from

A proposal from another chat suggested this order: REAPI cache, Nix binary cache,
remote execution in Firecracker, then a runner-up integration. Its storage split is
kept. Its order and last step are not.

| The proposal said | This plan | Why |
|---|---|---|
| Bytes on ZFS, metadata in Postgres | Kept | Matches [ARCHITECTURE](../ARCHITECTURE.md) Authority and Durability. The two stores share no transaction, so publication needs an order; see Invariants |
| Only Hearth's workers write action results | Kept | Same lesson as the runner plan's piece 6 on poisoning |
| REAPI cache first, as a quick win | Last, and on demand | A cache-only stage has no workers, so only clients could write results, which breaks the rule above. The tree has no Bazel, Buck or Pants files; it has 27 `Cargo.toml` and 4 `flake.nix` |
| Serve a Nix binary cache signed with an Ed25519 key | Kept, with one key per team | `nix-grpc-builds.md` section 7 gives each team its own store, builder and key |
| One compromised agent "poisons everyone's builds" | The trust domain is a team | Nothing is shared across teams. A digest proves integrity, not the right to read |
| Snapshot restore is an existing primitive, in milliseconds | Build it, then measure it | Hearth has no memory snapshots. See piece 5 |
| "Only the input tree mounted" | Open question, piece 6 | `vm_config` has one drive. Firecracker's docs do not mention virtio-fs or 9p |
| Make Hearth a place type in runner-up | Dropped | Slice 5 is already a Rust scale-set client on #13, at the owner's request. In runner-up's terms this is a new `provider`, which means Go code in its tree |
| Jobs get the caches for free | Only jobs that use Nix or a REAPI client | O-2 in the runner plan may give general CI an Ubuntu image. Cargo and npm work gains nothing from this plan |
| Cap CPU-seconds, charge the person who started the work | Cap kept; the charge depends on B-5 | CI jobs have no person: `ci_jobs` and `usage_samples` record a team |

## Invariants

1. **Postgres is the authority; ZFS holds bytes.** Write and verify the bytes, then
   commit the row. A row whose bytes are missing is a miss, and it is repaired, never
   served. Bytes with no row are garbage. An interrupted publication stays uncertain
   until it is reconciled.
2. **A team is the trust boundary.** No read, write, existence check or dedupe crosses
   it. A wrong-team request gets the same answer as a path that does not exist.
3. **Only code Hearth ran may write a shared result.** A client or guest may never
   write a result that someone else will trust.
4. **Build infrastructure is separate from machine lifecycle.** This repeats the
   invariant in `nix-grpc-builds.md`. With the cache or builder down, machines still
   start, stop, persist and clone.
5. **No credential in a guest image or template.** A guest's cache access comes from
   the machine it is, not from a file an agent can copy (B-3).
6. **Every refusal guard has a red proof, or the decision log says it has none.** Proofs only
   cover the defects they were written for: 33 of 33 egress proofs passed with ten real bugs
   present. So each piece also gets a security review before it is called done.

## Decisions for the owner

Pieces that touch a host or a machine wait until #13 has landed and its smoke has run.
The checking core of piece 2 was built first, because it is a new crate that touches
neither and needs no builder. These decisions can wait until the piece that needs them.

| # | Question | Recommendation | Why, and what it costs |
|---|---|---|---|
| B-1 | Build REAPI now, or when a repository needs it? | When a named repository needs it | Nothing in Hearth's tree is a client. **Cost:** a person using Bazel on Hearth gets no remote cache until then |
| B-2 | Which machine is the dedicated builder? | The owner names it | `nix-grpc-builds.md` already waits on its SSH destination and scoped identity, and rules out a co-located fallback. **Cost:** without one, pieces 1 to 3 cannot start. Reopening that rule is the owner's decision alone |
| B-3 | How does a guest reach the read path? | Over vsock, through `hearth-guestd`, as model calls do | K-D2 in `slice-3-keyless-models.md`: there is one socket per machine, so identity comes from the socket, and stock Nix needs no plugin. **Cost:** it departs from section 7's per-machine mTLS certificate for reads. Section 7's certificate still applies to builds |
| B-4 | May warm templates write guest memory to disk? | Yes, for templates only, never for a machine a person has used | ARCHITECTURE says a host keeps guest memory off disk, and the snapshot file is a dump of all memory pages. A template snapshotted before any person, grant or secret holds nothing private. **Cost:** that rule must be amended, and a proof must show a template holds no secret |
| B-5 | Who pays for a CI build? | The team for CI; the person when a thread started it | CI machines have no person by design. **Cost:** a per-person budget cannot stop a CI run, so CI needs a team cap |
| B-6 | Who may publish to a team's cache? | Builds of a default-branch `push` and of people's own requests; pull requests read only | The same rule as the runner plan's piece 6. A team key signs what its builder builds, and a signature says who built a path, not that the derivation was benign. **Cost:** a pull request rebuilds whatever is not already published |

## Pieces

Each piece is finished, tested and reviewed before the next starts. Builds take turns
on this machine, and a host check that needs root on Linux KVM is the owner's to run.
Pick migration numbers only when implementing: 0095 is already claimed twice.

### Piece 0: land what this depends on

Not part of this plan. #13 merged, its smoke run with a guest image from the merged
commit. **Done when** the runner and the egress classes have run on a real host; the
decision log says they have not.

### Piece 1: the Nix spike

Section 1 of `nix-grpc-builds.md`, unchanged, on the builder from B-2. Its acceptance
is this piece's acceptance: verified transfer, unauthorized certificates refused,
outputs retained under GC pressure, offline devShell entry, and a real machine booted
from a remotely built image. **If it fails,** stop and report. Pieces 2 and 3 assume
it passed.

### Piece 2: one team's published store

Per team, a dataset of the [binary cache layout](#sources): `nix-cache-info`,
`<hash>.narinfo` and NAR files. The team's builder runs
`nix copy --to 'file://DIR?compression=none&secret-key=KEY'` for a build's outputs, so every
path is signed, content-addressed ones included, and the key stays on the builder. Hearth
checks that directory and publishes only the view it renders, never the builder's own
metadata files: stock Nix fails on unsigned fields there (see the
[decision log](../decisions/build-cache.md)).

Postgres gets one row per published store path: team, path, NAR hash, size and the
build that produced it. It gets one row per publication too, and the journal records
the publication, not each path.

**Done when** stock Nix with `require-sigs` substitutes a published closure from the rendered
view, and an unsigned path, a path signed by another team's key and a
truncated NAR are each refused. The signature covers the store path, NAR hash, NAR
size and references, and does not cover `URL`, `Deriver` or `CA`. So a proof must
show that the served NAR is checked against the signed hash.

**Built so far:** `crates/hearth-nix-cache` checks a staged directory against the roots the
caller names, returns a `Publication` only if everything holds, and writes the view to publish.
Against the fixture real Nix wrote, those refusals pass and stock Nix substitutes the view, on a
Mac only. **Not built:** the dataset, the copy on a builder, the Postgres rows and the journal
entry. Publication moves bytes and commits rows, so it needs invariant 1's order, a migration
number and a host, and it waits for piece 0 and B-2.

### Piece 3: the read path for guests

A small host-side reader that answers `GET` for one team's rendered views, reached the way B-3
decides. The machine's socket names the machine, and Postgres names its team. It does
no writes at all, because publication is piece 2.

`hearth-guestd` already relays `127.0.0.1` ports to vsock, so Nix sees a plain
`http://127.0.0.1` substituter. Every account on a shared machine can reach that port,
so a read carries the machine's authority and no person's. The substituter setting and
the team's public key are written when the machine starts, not baked into an image, so
a template carries neither. The Ubuntu image needs its kernel's vsock support checked.

**Done when**, in a real guest on a named host:

- stock Nix substitutes a closure with no credential on the machine's disk;
- a machine of another team gets the same answer for a path that exists as for one
  that does not, and timing is not claimed as equal unless measured;
- with the reader stopped, the guest falls back or fails clearly, and the machine's
  lifecycle is untouched;
- after a restart of the control plane, access follows the current team, not a cached
  one.

**Abort if** relaying through vsock is too slow for NAR transfers. Measure this before
building further. If it is, the alternative is a listener per slot on the TAP address,
as the egress proxy has, which K-D2 chose against and needs the owner's decision.

### Piece 4: retention

Reachability from roots in Postgres, not file timestamps, as the proposal says. But
reachability alone frees nothing if every published output is a root, so roots need
their own lifecycle:

- **Roots:** templates in use and their rollback candidates, the newest publication
  per (repository, branch), and anything a person pins.
- **Evictable publications:** the rest, oldest recorded use first, when the dataset
  passes a limit the operator sets. Use is recorded by the reader, in batches, not per
  request.
- **Collection:** paths unreachable from any remaining publication, following
  `References`. Commit the row removal first, then delete bytes, so a crash leaves
  garbage and never a row with missing bytes.

The builder's own GC stays separate: `nix-grpc-builds.md` found no GC-root RPC. **Done
when** a closure stays whole under pressure while a guest is reading it, and a removal
interrupted at each step recovers. Disk sizing is not estimated here; measure it from
real publications.

### Piece 5: warm fork, measured

Approved as a direction on 2026-11-03 in [the Vibemon decision](../decisions/vibemon.md);
not built. Every Hearth start is a boot today. The nested aarch64 baseline in the
[latency matrix](../verification/latency-matrix-2026-10-29/README.md) has a median
wake of about 20 s and a cold start of about 26 s. That is a nested baseline, not a
real host. Firecracker's docs publish no restore latency, so no number is promised
here.

What the spike must settle, from Firecracker's own docs:

- **Entropy.** Firecracker writes a new VMGenID on resume. Linux reseeds from it from
  5.18 on ACPI systems; DeviceTree systems need 6.10. On aarch64, Firecracker's latest
  supported kernel is 6.1, so it needs that binding backported. Check the kernels
  Hearth actually boots. There is a window between resume and reseed, so a template
  must not hand out secrets before it.
- **Identity.** Firecracker warns that when two VMs resume from one snapshot, unique
  identifiers, random numbers and tokens meant for one use may be used twice. SSH host
  keys, machine IDs and accounts must be set after the fork.
- **Devices.** Open vsock connections close on resume, and the host re-binds its
  listeners. TAPs are restored by name, so a clone needs `network_overrides`, and it
  resumes with the guest IP of the template. Disks must be at the recorded paths, and
  the load API has no drive override.
- **Same machine.** Restoring needs an identical software and hardware configuration,
  and GIC versions must match on aarch64. So a template belongs to a host class, and a
  Firecracker or host kernel upgrade invalidates it.
- **Memory file.** It must stay available for the VM's lifetime, because pages load on
  demand. It is a dump of guest memory, so it is treated as secret (B-4).
- **Journal.** A boundary recording "forked from template T at generation G".

**Done when** cold start and fork are measured on one named real host with
`scripts/latency_matrix.py`, the time to first useful command is reported as well as
time to resume, two forks show distinct random output, host keys and machine IDs, and
the owner has decided from those numbers whether to continue. Warm CI runners in the
runner plan's piece 6 can use the result whatever B-1 decides.

### Piece 6: REAPI with remote execution

Only after B-1 names a repository, and only after piece 5. Cache and execution ship
together, because that is the only way Hearth's workers are the writers.

- **Who writes.** Advertise `action_cache_update_capabilities.update_enabled = false`
  and refuse `UpdateActionResult` from clients. The proto names no status for that
  refusal, so test what real clients do with it. Clients still upload inputs to CAS.
- **Instances.** One `instance_name` per team. The spec leaves its meaning to the
  server and promises no isolation, so Hearth enforces it, with a CAS per team.
  `FindMissingBlobs` is an existence check, so it stays inside the team too.
- **Revocation.** `Action.salt` is chosen by the client, so it cannot revoke anything.
  Add a server-side generation per team, so a poisoned set can be disowned.
- **Lifetimes.** The proto gives no duration, only "for some period of time" after
  `GetActionResult`, and it says lookups SHOULD extend lifetimes. Pick a period, record
  use as in piece 4, and treat action results as evictable roots. Test a client's
  builds under eviction, including ones that do not download outputs.
- **Each action.** One forked microVM with no network. `Action.timeout` is required,
  with a maximum: the proto says a longer client timeout MUST be rejected. It covers
  execution only, so queue time needs its own bound.
- **Input tree: open.** Options are a read-only block image per action, virtio-pmem or
  a vsock transfer. `PATCH /drives` changes a backing file after boot, but its doc
  covers a cooperative guest that has not mounted the device and never mentions
  restore. Prove that flow before relying on it, or use another option.
- **Dependencies.** REAPI defines no fetching. Remote Asset is a separate API, and its
  `checksum.sri` qualifier is optional for servers. Leave it out at first, so clients
  fetch their own. If added, it goes through an egress class. The proxy allowlists
  names and checks no hashes, so the hash check is the fetcher's own.
- **Cost and caps.** `usage_samples` is per minute and per machine size, which is too
  coarse for short actions. `machine_usage.cpu_ns` holds the VMM's CPU time but is a
  replaced-in-place cache "nothing is billed or audited from", so it cannot be the
  ledger. Add one row per action with the team, the person if any (B-5), CPU time read
  at the end, and the wall time. Admission refuses when the cap is reached, as
  `gateway_accounting` does. REAPI has no CPU limit field, so the limit is Hearth's;
  the reading can go back in `auxiliary_metadata`.

**Done when** the named repository builds through it with real cache hits, another
team's action and digest guesses are refused, a guest cannot reach the network from an
action, an action over its timeout or cap stops, and a restart mid-action reconciles
without publishing a partial result.

**If someone needs a cache before execution exists:** a writable instance scoped to
one person, never read by anyone else, keeps invariant 3. It is not the shared cache,
and nothing should describe it as one.

## Not in this plan

- runner-up, as a dependency or a provider. The runner plan already drew what it
  borrows.
- Sharing across teams, including dedupe.
- Content-addressed derivations, which are experimental. `nix-grpc-builds.md` says not
  to rely on them.
- Replacing nix-grpc-store. The read path is added beside it; builds still go through
  the builder.
- A cache for Cargo or npm. The ZFS seed machine in the runner's decision log remains
  the answer for non-Nix CI, off by default. The verify cache in
  [`fleet-verify-cache-and-closures.md`](fleet-verify-cache-and-closures.md) caches
  verdicts, not bytes, and stays separate.
- Hosting this on the Mac. Live and the test VMs already contend for one external
  drive, so nothing here should be sized against that setup.

## Sources

Hearth, at `5777d1dd`: `docs/ARCHITECTURE.md`; `docs/plans/nix-grpc-builds.md`;
`docs/plans/github-actions-runner.md`; `docs/decisions/github-actions-runner.md`;
`docs/decisions/vibemon.md`; `docs/plans/slice-3-keyless-models.md` (K-D2);
`crates/hearth-host/src/firecracker.rs` (`vm_config`); migrations `0031`, `0040` and
`0092`; `crates/hearth-egress/src/config.rs`.

External, read on 2026-11-05 and not run:

- [REAPI `remote_execution.proto`](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto):
  `UpdateActionResult`, `update_enabled`, `instance_name`, `Action.salt`,
  `Action.timeout`, `GetActionResult` and `FindMissingBlobs` lifetimes,
  `auxiliary_metadata`.
- [Remote Asset `remote_asset.proto`](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/asset/v1/remote_asset.proto)
  and [`qualifiers.md`](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/asset/v1/qualifiers.md).
- [Nix binary cache protocol](https://github.com/NixOS/nix/tree/master/doc/manual/source/protocols/binary-cache):
  layout and narinfo. What a signature covers is not in the manual; it comes from
  `ValidPathInfo::fingerprint` in
  [`src/libstore/path-info.cc`](https://github.com/NixOS/nix/blob/master/src/libstore/path-info.cc).
- [Firecracker `docs/snapshotting/`](https://github.com/firecracker-microvm/firecracker/tree/main/docs/snapshotting):
  `snapshot-support.md`, `random-for-clones.md`, `network-for-clones.md`,
  `versioning.md`. Also `docs/api_requests/patch-block.md`, `docs/pmem.md`,
  `docs/vsock.md`, and `src/firecracker/swagger/firecracker.yaml` for the load
  parameters. No virtio-fs or 9p was found in its docs, which is an absence and not a
  statement from the project. Hearth deploys 1.17.0, and these were read at `main`,
  so recheck them against the deployed version in piece 5.
- [runner-up](https://github.com/kunchenguid/runner-up): `README.md`,
  `internal/config/config.go`, `internal/agent/agent.go`.
