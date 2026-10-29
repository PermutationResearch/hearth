# Verify cache and dependency-closure workspaces

Status: design, 2026-10-29, from `slice-2/control-plane` at `7b97ee2`. Nothing
is built. Both items serve the same goal: a hundred stories should not each pay
for a full checkout and a full check run when the inputs are identical.

Sequencing: the landing review gate (`fleet-landing-review.md`) lands first. Both
items below change what a *verify* is, and the gate decides who may publish what
a verify proved.

## 1. Verify cache

### What is being cached

`worker.rs` builds a `Verification { script, timeout_secs }` from
`RunContext.verify` and calls `integrator.verify_outcome(candidate, verification)`,
which produces `VerificationOutcome::Verified(verified)` carrying
`verification_sha256`, `log_sha256` and `log_path`. That triple — verdict plus
retained log — is the cacheable object. The candidate commit it was produced
for is already immutable.

### Key

```text
key = sha256(version          // bump when this tuple changes
           || candidate_commit
           || scripts_digest  // each script, NUL-separated
           || toolchain_digest
           || env_digest
           || closure_digest)
```

- `toolchain_digest`: the exact `rustc`/`cargo` version strings the candidate
  is built with, plus the lockfile digest. A toolchain change must miss.
- `env_digest`: the allowlisted environment the verification may read
  (`PATH`, `HOME`, locale, `HEARTH_*`). Never a raw dump of the parent env.
- `closure_digest`: from item 2 below. Without it, a "hit" could reuse a verdict
  produced when a path dependency was outside the materialised tree.

Key derivation belongs in a pure module (`crates/hearth-verify-cache`, no I/O,
same shape as `hearth-hashline`) so it can be property-tested without Postgres:
the same inputs always produce the same key, any input change produces a
different one, and concatenation of fields is unambiguous (length-prefix each).

### Storage

```sql
CREATE TABLE fleet_verify_cache (
  key text PRIMARY KEY CHECK (key ~ '^[0-9a-f]{64}$'),
  repo text NOT NULL,
  target_ref text NOT NULL,
  candidate_commit text NOT NULL CHECK (candidate_commit ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
  scripts_sha256 text NOT NULL CHECK (scripts_sha256 ~ '^[0-9a-f]{64}$'),
  toolchain_sha256 text NOT NULL CHECK (toolchain_sha256 ~ '^[0-9a-f]{64}$'),
  closure_sha256 text NOT NULL CHECK (closure_sha256 ~ '^[0-9a-f]{64}$'),
  log_path text NOT NULL,
  log_sha256 text NOT NULL CHECK (log_sha256 ~ '^[0-9a-f]{64}$'),
  verdict_sha256 text NOT NULL CHECK (verdict_sha256 ~ '^[0-9a-f]{64}$'),
  created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  last_hit_at timestamptz,
  hits bigint NOT NULL DEFAULT 0
);
```

`worker_scripts.rs` already keeps retained output under the run's artifact root;
the cache references a retained log by path and digest, exactly as
`verified()` records them today. A hit is only a hit if the log still exists and
still hashes to `log_sha256`; otherwise treat it as a miss and overwrite.

### Rules that keep it honest

- **Opt-in per run.** `fleet_runs.cache_verify boolean NOT NULL DEFAULT false`.
  A run whose checks touch anything outside the candidate (network, a shared
  service, wall-clock) must never be served from cache, and only the owner can
  say which is which.
- **A hit is still a receipt.** The integration row records
  `verification_sha256` = `verdict_sha256` and the retained log, so a reviewer
  sees the evidence and can tell it was reused (`fleet_verify_cache.hits`).
- **Never cache a rejection as an approval.** Rejections are cheap to recompute
  and expensive to get wrong; store verified outcomes only.
- **Purge with the run.** `fleet/retention.rs` deletes retained diagnostics for
  expired runs; it must delete cache rows pointing at those logs in the same
  transaction.

### Touch points

`worker.rs` (compute key, look up, short-circuit `verify_outcome`, store on miss,
record `fleet.verification.cached` or `fleet.verification.ran`), `store.rs`
(insert/lookup/purge), `retention.rs` (purge), `http.rs` or the console (hit
count on the integration row).

### Tests and red proofs

PostgreSQL: identical inputs hit and reuse the same log digest; changing the
script text, the toolchain digest or the closure digest each miss; a deleted log
turns a hit into a miss; a rejection is never stored; retention removes the row
with the log. Red proofs: return a hit without comparing the toolchain digest;
return a hit for a cached rejection.

## 2. Dependency-closure workspaces

### What the diagram asks for

Each sandbox claims "its dependency closure only" — not the whole checkout.
Today `export_seed` ships the repository and `WorkerWorkspace::initialize`
materialises it in the VM; the cost is per-attempt and independent of the story.

### Mechanism

Git already has the primitive: a partial clone with sparse checkout.

```bash
git clone --filter=blob:none --no-checkout <canonical> <workdir>
git sparse-checkout init --cone
git sparse-checkout set <closure paths>
git checkout <base>
```

Registry dependencies come from the shared cache the worker already has; only
workspace members and build inputs need materialising. So the closure is:

1. every workspace member whose package root contains a changed path;
2. those members' transitive **path** dependencies (never registry deps);
3. workspace-level inputs: root and per-member `Cargo.toml`, `Cargo.lock`,
   `.cargo/config.toml`, `rust-toolchain*`, `build.rs` plus the directories they
   read (`links`, `include_dir!` targets, `assets/`), and `.gitattributes`
   matching those paths.

`closure_digest` = sha256 over the sorted closure path list plus the content
digest of each workspace-level input, so it changes exactly when the inputs do.

### Fail closed

Sparse checkouts break in one direction: a needed path is absent and the build
fails confusingly, or worse, a check silently covers less than it claims. So:

- after materialising, run `cargo metadata --offline --no-deps` inside the
  workspace and require the package set to equal the closure's member set;
- run one `cargo check --offline --workspace` before the agent starts; a
  dependency error means the closure was wrong, and the attempt is failed with
  `closure.incomplete` rather than handed to the agent;
- record `closure_digest` on the attempt, and let `verify` refuse to run when
  the digest of the live tree differs.

### Touch points

`worker.rs` (`export_seed`, `WorkerWorkspace::initialize`, the new preflight
check), `worker_scripts.rs` (sparse checkout command, metadata assertion),
`store.rs` (`fleet_attempts.closure_digest`), `integration.rs` (`prepare`
already rejects paths outside `allowed_paths`, which keeps the closure honest
against the probe).

### Tests and red proofs

A story touching one crate materialises that crate and its path dependencies and
nothing else; a story touching two crates whose members are unrelated materialises
both; a build-script data directory outside the cone is materialised or the
preflight refuses; a missing path dependency fails the closure check instead of
reaching the agent. Red proofs: skip the metadata assertion, skip step 2 — an
attempt then builds against a stale sibling member.

## What each buys

| Item | Removes | Risk if skipped |
|---|---|---|
| Landing gate | unreviewed autonomous publish | 25× parallel unreviewed landings |
| Verify cache | repeated identical check runs across stories | latency only (safe to skip) |
| Closure workspaces | per-attempt full checkout cost | latency and VM disk (safe to skip) |

The gate is a correctness feature. The other two are cost features and can wait
for a measurement that shows they matter: land the gate, then measure how much
of a hundred-story run is checkout and verification, then build whichever of the
two that measurement justifies first.
