# Vendored upstream: nanocodex

**Do not edit anything in this directory.** It is an unmodified copy of upstream,
pinned so that ports into first-party crates can be checked against real source
rather than reconstructed from memory. Adaptations belong in `crates/hsm-*`.

| | |
|---|---|
| Upstream | https://github.com/gakonst/nanocodex |
| Pinned commit | `81386c9885c96c91fba235d634e391b198e660f1` |
| Commit date | 2026-07-19T18:21:48-07:00 |
| Commit subject | `feat(web): add commit navigation rail` |
| Vendored on | 2026-07-19 |
| Upstream license | **`MIT OR Apache-2.0`** (dual-licensed) |

## Licensing

Upstream's workspace `Cargo.toml` declares `license = "MIT OR Apache-2.0"`, and
both `LICENSE-APACHE` and `LICENSE-MIT` ship here unmodified.

Note this corrects `docs/company-os/EMBEDDABLE_AGENT_CORE_ADOPTION.md`, which
described upstream as Apache-2.0 only. Dual licensing means we may **elect** MIT,
whose obligations are markedly lighter — retain the copyright notice and license
text, with no `NOTICE` file and no requirement to mark modified files.

**We nonetheless comply with the stricter Apache-2.0 terms.** Apache-2.0 §4
compliance also satisfies MIT, so electing the stricter path is never wrong, and
the modification-marking requirement produces exactly the provenance trail we want
for our own auditability. Concretely:

- this vendored tree stays byte-identical to upstream (enforced, see below);
- `NOTICE` at the repository root names nanocodex and its copyright holder;
- every first-party file containing ported code carries a provenance header
  naming the upstream path and this commit SHA, and stating what was changed.

If the licensing posture is ever revisited, that is a legal decision, not an
engineering default — do not silently switch the election.

## What is vendored

Included: `crates/` (all 7 upstream crates), `Cargo.toml`, `Cargo.lock`,
`README.md`, `LICENSE-APACHE`, `LICENSE-MIT`.

Deliberately excluded, to keep the vendored tree small — these are **not** needed
by the four subsystems being adopted (event loop, context management, code mode,
tool calling): `.git/` (11M), `web/` (18M), `bindings/`, `evals/`, `examples/`,
`docs/`, `harbor_adapter/`, `bin/`.

`bindings/` becomes relevant at adoption Phase 7 and must be re-vendored then;
re-pin at that point rather than assuming this snapshot still matches upstream.

## Build isolation

`third_party` is listed in the root `Cargo.toml` `[workspace] exclude`, so these
crates are never built, linted, or tested as part of Company OS. They exist to be
read and diffed, not compiled.

## Drift check

`MANIFEST.sha256` pins the SHA-256 of every vendored file.
`scripts/check-vendored-nanocodex.sh` verifies the tree still matches it, which
catches accidental edits to code that is supposed to be a pristine reference.

To intentionally re-pin to a newer upstream commit: re-copy, regenerate the
manifest, update the SHA above, and re-verify every provenance header that cites
the old SHA — a stale header is worse than none, because it claims a correspondence
to source that no longer holds.
