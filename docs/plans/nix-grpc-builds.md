# nix-grpc-store integration: remote images, then private repo prebuilds

Status: implementation started 2026-10-18; pinned operator flake and lock added, Linux ARM evaluation passed. Binary compatibility and the remote delivery/guest spike are not proved. The user explicitly selected a **dedicated remote Linux builder**, with `fcnest` as receiver/boot host and **no co-located fallback**. Execution now waits for its authorized SSH destination and scoped identity. This preserves both milestones and does not declare the account cutover or in-progress console telemetry verified.

## Invariants

- Build infrastructure is separate from machine lifecycle. Builder outage must not prevent existing machines from starting, stopping, persisting or cloning an already-materialized permitted image. Last-good published templates remain usable.
- Use the user-selected dedicated remote Linux builder and direct remote-store builds, not the trusted remote-builder hook. No ambient SSH identity, co-located-store fallback or second local builder VM is authorized. Evaluation/source staging is isolated from the privileged receiving materializer.
- Pin the wrapped Nix client and nix-grpc-store revision together in separate operator tooling. Preserve `images/nixos/flake.lock`.
- Require mTLS, explicit roles, signed artifacts, receiver-side verification and retention until transfer and publication are durably acknowledged. Certificate roles are not tenant isolation.
- Never put forge/provider credentials, signing private keys or credential-bearing URLs in manifests, guest images or logs.
- Do not report a build, transfer, import or publication complete based on an RPC success alone. Readiness requires verified artifacts and guest checks on a named target host. Reconcile uncertain outcomes before retrying side effects.

## Current evidence and blockers

- `images/nixos/flake.nix` exports bare ext4 `rootfs` and Firecracker `kernel` for `aarch64-linux` and `x86_64-linux`. The current guest registers `/nix-path-registration` at first boot (`images/nixos/guest.nix`). Preserve both contracts.
- `Host::image_import` (`crates/hearth-host/src/host.rs`) accepts local artifact paths, creates the rootfs/base snapshot, copies the kernel and writes metadata. It is not the proposed receipt-based materializer. Failures after rootfs creation still need explicit recovery before automating imports.
- `Control::list_images` aggregates host images for signed-in people. `Control::create_machine` forwards `req.image` to the host. Private templates require authorization at both paths; UI filtering is insufficient.
- Authorized host-runtime access to `fcnest` worked. Linux aarch64, PostgreSQL, KVM, ZFS, Nix, Node and existing kernel/rootfs fixtures were available. Current-source Linux release and console builds passed. These are prerequisites, not nix-grpc-store compatibility evidence.
- The earlier native debug test build exhausted Mac backing storage and caused VM I/O errors. Failed test-profile outputs and owned review build artifacts were reclaimed; the VM was recovered and trimmed. This spike started with **6.6 GiB free** on the Mac, performed evaluation only, then trimmed/stopped the idle receiver cleanly; the final reading was **5.6 GiB free**. Maintain the existing 4 GiB operating floor; aim for at least 8 GiB before substantial receiver verification. A dry run requires 346.1 MiB of downloads / 1.8 GiB unpacked dependencies, plus build temporary/output space: do not assume that fits without a separate build-capacity check.
- No nix-grpc daemon, certificate, signing domain or dedicated builder has been provisioned. Exact Nix/plugin compatibility, output retention and complete devShell export remain unproven. No gRPC build, signed transfer, GC-pressure experiment or remotely built guest boot has run.
- `build/nix/flake.nix` and its generated lock pin nix-grpc-store `199d78a4a8d45b480acde25f4a191e6034f94c5d` and a separate nixpkgs input at `26f4107e47e3ad0ffd0db220469ba83b6f6d96e8`. Client plugin and daemon both select the declared Nix 2.34.9 libraries instead of upstream's Nix-master default. The receiver's installed Nix is 2.35.3; neither that installation nor the guest image lock was changed.
- On Linux aarch64, `nix build --dry-run --no-link` evaluated both client/daemon derivations. `nix flake check --no-build --no-update-lock-file` passed for the client/daemon/default packages, synthetic derivation and devShell fixture. x86_64 evaluation was skipped by that command; no binary, certificate-role, signature, GC or boot test is claimed. The temporary evaluated source copy remains at `/home/cno.guest/hearth-nix-grpc-spike-cxu0wmeg` for resumption; it contains no credentials or signing keys.

## 1. Compatibility spike — required before broader integration

Use isolated builder and receiver Linux environments and an architecture available for real boot testing.

1. Inventory Nix versions, architecture, free/peak disk capacity, receiver tools and active users. Allocate disposable resources that cannot collide with Hearth's normal state or another session.
2. Pin compatible wrapped Nix/plugin tools in a separate flake, leaving the guest nixpkgs lock untouched. Record exact revisions and versions; a successful client startup alone is not compatibility proof.
3. Configure mTLS, explicit client roles and artifact signing. Reject unknown certificates/CNs and anonymous clients. Use `write` for direct builds, `read-only` for receiving copies; reserve `trusted`/GC for operators. Do not enable `trustClients` merely to make an unsigned transfer pass.
4. Build a synthetic derivation, then the existing Hearth `rootfs` and `kernel` outputs through the direct remote store. Explicitly copy outputs back with signature verification and pinned trusted public keys. Verify file hashes and architecture before any import.
5. Hold the complete output closures with explicit retention roots until the receiver durably acknowledges delivery. Exercise GC pressure and interrupted transfer; client disconnect must not silently discard a promised artifact.
6. Run an early synthetic devShell experiment: realize, transfer and enter the complete declared environment offline, then invoke its promised tools. Building one dependency is not complete devShell evidence.

Acceptance: verified transfer, unauthorized-certificate refusal, retained outputs under GC pressure, complete offline devShell entry and a real Hearth machine booted from the remotely built image. Unproven compatibility or delivery blocks milestone A.

## 2. Milestone A — repeatable remote image operator tooling

Deliver:

- `build/nix/flake.nix` and its lockfile for pinned plugin-enabled Nix tools.
- `scripts/build-image.sh` with explicit local/gRPC backend selection, immutable source snapshot and target architecture.
- A versioned artifact manifest: source revision, guest lockfile digest, target system, tool versions, output paths, signatures, file hashes and verification results. No credentials in manifests or logs.
- `scripts/smoke-nix-grpc-images.sh` covering remote build through actual guest acceptance.
- Deployment instructions covering certificates, signer trust, capacity, retained closures and recovery.

The script produces both artifacts, transfers/verifies them, and passes verified local files to the existing operator import operation. No database migration, guest networking change or build UI is required for this milestone.

Acceptance: remote build → verified local artifacts → import → boot/SSH → registered Nix store → stop/start persistence → clone identity checks. Wrong architecture, unsigned artifacts and incomplete transfers fail before import. Publish only after checks; do not expose an unchecked imported image as a ready template.

## 3. Reliable host materialization

Before coordinator-driven import, add a narrow materializer taking a staged artifact ID and expected manifest digest, not arbitrary paths or shell commands. Receiver-owned staging must be immutable to the requester throughout verification and import.

Validate architecture, permitted paths, hashes and provenance. Persist receipts keyed by host/artifact and record attempt-owned resources. Recover failures after rootfs creation, kernel copying and metadata writing. The privileged materializer must never evaluate repository Nix or execute repository hooks.

Acceptance: duplicates return the existing receipt; interruption yields a complete result or explicit recoverable incomplete state. Cleanup removes only resources owned by the attempt. Every new refusal guard has a regression demonstrated to fail without that guard.

## 4. Durable jobs and private template authority

Add durable build requests/attempts/artifacts/templates and per-host receipts, then central permissions for configure/request/view/cancel/use. Select private templates by team/repo-scoped ID; restrict legacy image-name selection to explicitly public base images.

Use bounded leased workers, cancellation and restart reconciliation. API/CLI submissions return a job ID immediately. Proposed progression:

`queued → resolving → building → transferring → verifying → importing → checking → ready`

Failure, cancellation and interruption are distinct. Readiness belongs to a target host, not merely a global build record. Allocate migration numbers only when implementing against the then-current tree (currently through `0017`).

Acceptance: fresh/upgrade migrations, restart recovery, cancellation, and denial proofs for another team's listing, logs, downloads and machine creation, including guesses of private host image names.

## 5. Milestone B — manual team/repo prebuilds

Start with approved repositories, immutable commits and locked flakes. Reuse/implement the planned repo broker for access checks, resolution and sanitized checkout; forge credentials stay there. Explicitly support or reject private flake inputs, submodules and Git LFS rather than silently omitting them.

Evaluate/build in isolated team domains. Realize the selected devShell and explicitly selected package/check outputs. Compose a fresh template from a trusted base, complete environment closure and clean source seed; register embedded Nix paths and retain environment roots. Personal checkouts use account-aware initialization.

Keep platform image builds separate from private repo store/signing domains. Templates must exclude personal homes, credentials, principals, machine IDs, SSH host keys and run logs.

Acceptance: two machines enter the declared environment offline, run promised tools, have distinct identities and diverge independently. Commit, lockfile, architecture and base-image changes invalidate reuse. Cargo/npm work is not called precompiled unless explicitly built and verified.

## 6. Automatic refresh and controlled rollout

Only after manual prebuilds pass: authenticated Forgejo/GitHub events enter through the repo broker, resolve exact commits and deduplicate delivery. Older completed jobs cannot replace newer branch pointers. Begin with one team and expose console status only from durable job state.

Retention must account for Nix closures, published templates, rollback candidates and ZFS clones. Measure queue/build/transfer/import/checking separately on cold and warm runs against the local baseline; upstream transfer benchmarks are not Hearth measurements.

Acceptance: builder outage, certificate expiry, transfer loss, cancellation, worker restart, GC pressure and import-failure drills leave existing machines and last-good templates usable. Rollback disables submissions/refresh and restores prior aliases without deleting machines or referenced artifacts.

## Source

[Mic92/nix-grpc-store upstream installation, direct-build, TLS and access-control documentation](https://github.com/Mic92/nix-grpc-store), with package expressions reviewed at pinned revision `199d78a4a8d45b480acde25f4a191e6034f94c5d`. Nix evaluated those expressions through the isolated operator flake; no upstream binary, daemon or test was run. Upstream states direct builds support `--store grpc://… --eval-store auto`; outputs remain remote and require explicit transfer. Its `write`, `read-only` and `trusted` roles do not establish per-team data isolation.
