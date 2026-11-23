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

**Status, 2026-10-21: implemented in hearth-host and checked with `FakeSys` tests.** Not run against a real filesystem helper or a real import; see [host-materializer](../verification/host-materializer-2026-10-21/README.md).

- **Staging.** `hearth-host image stage <dir>` copies `manifest.json` and the two payload files it names into `<root>/staging/<artifact-id>/`. The directory is `0700`, so only the host can reach it, and the files are read-only.
  - The payloads must be regular files, not symlinks, and still the files that were checked when they are opened.
  - The manifest (`crates/hearth-host/src/artifact.rs`, version 1) is strict: unknown fields are refused, and payloads are bare file names.
- **Materializing.** `image materialize <artifact-id> --manifest-sha256 <hex>` checks, before anything is created:
  - the staged manifest's digest against the one the requester expected;
  - the manifest's system against this host's;
  - each payload's digest;
  - the rootfs's superblock (ext4 or squashfs);
  - the kernel's header (ELF, arm64 Image or bzImage) against the system.

  It then imports and writes a receipt, at `<root>/receipts/<artifact-id>.json`. Asking again returns the same receipt, and a different manifest digest is refused. The materializer evaluates no Nix and runs no hooks. It records the manifest's signatures as provenance but does not verify them.
- **Ownership and recovery.** Every import, including the operator's path-based `image import`, is first recorded at `<root>/imports/<token>.json`.
  - Its dataset is created tagged `hearth:import=<token>`, and its kernel file is named `<name>.<token>.vmlinux`. The image record is the commit point.
  - A failed import removes only the dataset carrying its own tag, and its own kernel file.
  - An interrupted import holds its image name until `image recover <token>` (or the next `materialize` of the same artifact) finishes it, if its record was written, or rolls it back.
  - While the filesystem helper's ownership is uncertain, nothing is removed.
  - This also fixes the path import's old gap: a kernel-copy failure used to leave the volume behind and block the name.
- **Still open for this section:** receipts are keyed by artifact on each host; keying by (host, artifact) is the coordinator's job (section 4). There is no RPC for these commands yet.

## 4. Durable jobs and private template authority

Add durable build requests/attempts/artifacts/templates and per-host receipts, then central permissions for configure/request/view/cancel/use. Select private templates by team/repo-scoped ID; restrict legacy image-name selection to explicitly public base images.

Use bounded leased workers, cancellation and restart reconciliation. API/CLI submissions return a job ID immediately. Proposed progression:

`queued → resolving → building → transferring → verifying → importing → checking → ready`

Failure, cancellation and interruption are distinct. Readiness belongs to a target host, not merely a global build record. Allocate migration numbers only when implementing against the then-current tree (currently through `0017`).

Acceptance: fresh/upgrade migrations, restart recovery, cancellation, and denial proofs for another team's listing, logs, downloads and machine creation, including guesses of private host image names.

**Status, 2026-10-21: template authority is implemented; build jobs are not.** Build jobs wait for the builder (section 1). See [image-templates](../verification/image-templates-2026-10-21/README.md).

- **Private and public images.** A host marks an image it materialized with its artifact (`Image::artifact`). It creates a machine from that image only for a request naming the artifact, and to any other request the image does not exist: the same "no image named" error as a missing one. Images an operator imported from paths have no artifact; they are the public base images, chosen by name as before.
- **Templates.** Migration 0035 adds `image_templates` (one per team and name, one build: its manifest digest) and `template_hosts` (one receipt per (host, artifact), at most one per template and host).
  - An instance admin gives a host's artifact to a team with `POST /api/v1/teams/{team}/templates` `{name, host, artifact}`, from the host's `receipt`.
  - An instance admin records another host holding the same build with `PUT /api/v1/teams/{team}/templates/{template}/hosts/{host}` `{artifact}`; a different build is refused.
  - The team's members list its templates with `GET /api/v1/teams/{team}/templates`, and create machines with `{"template": name}` in place of `{"image": name}`. Such a machine is placed only on a host where its template is ready, and the create names that host's artifact.
- **Names.** `GET /api/v1/images` and a host check's image list hold only public images. A guessed private host image name gets the same answer as a name no host has, whether or not the host was checked, for its own team as for another.
- **Not built:** build requests, attempts, leased workers, cancellation and restart reconciliation, and the build logs and downloads the acceptance names. None of those exists without the builder.
- **Lifecycle, 2026-10-21** ([template-lifecycle](../verification/template-lifecycle-2026-10-21/README.md)):
  - An instance admin retires a template (`DELETE /api/v1/teams/{team}/templates/{template}`) or takes it off one host (`DELETE .../hosts/{host}`).
  - A host check takes it off a host that no longer holds its image.
  - A template ready on no host answers 409.
  - The console offers a team's ready templates when creating a machine.
  - Templates cannot be renamed.

## 5. Milestone B — manual team/repo prebuilds

Start with approved repositories, immutable commits and locked flakes. Reuse/implement the planned repo broker for access checks, resolution and sanitized checkout; forge credentials stay there. Explicitly support or reject private flake inputs, submodules and Git LFS rather than silently omitting them.

Evaluate/build in isolated team domains. Realize the selected devShell and explicitly selected package/check outputs. Compose a fresh template from a trusted base, complete environment closure and clean source seed; register embedded Nix paths and retain environment roots. Personal checkouts use account-aware initialization.

Keep platform image builds separate from private repo store/signing domains. Templates must exclude personal homes, credentials, principals, machine IDs, SSH host keys and run logs.

Acceptance: two machines enter the declared environment offline, run promised tools, have distinct identities and diverge independently. Commit, lockfile, architecture and base-image changes invalidate reuse. Cargo/npm work is not called precompiled unless explicitly built and verified.

## 6. Automatic refresh and controlled rollout

Only after manual prebuilds pass: authenticated Forgejo/GitHub events enter through the repo broker, resolve exact commits and deduplicate delivery. Older completed jobs cannot replace newer branch pointers. Begin with one team and expose console status only from durable job state.

Retention must account for Nix closures, published templates, rollback candidates and ZFS clones. Measure queue/build/transfer/import/checking separately on cold and warm runs against the local baseline; upstream transfer benchmarks are not Hearth measurements.

Acceptance: builder outage, certificate expiry, transfer loss, cancellation, worker restart, GC pressure and import-failure drills leave existing machines and last-good templates usable. Rollback disables submissions/refresh and restores prior aliases without deleting machines or referenced artifacts.

## 7. In-guest builds through the team store

Scope: a person or agent running `nix build` inside a NixOS guest has it built on the team's dedicated builder instead of in the guest. This depends on the compatibility spike (section 1) and on the per-team store and signing domains of milestone B (section 5), and changes neither milestone.

Today `images/nixos/guest.nix` sets only `experimental-features`, so in-guest builds run in the guest and substitute from the NixOS default cache. That default stays until the acceptance below passes.

**What is and is not offloaded.**

- Only Nix derivations. A `cargo build`, `npm install` or test run in the guest still runs there unless the project expresses it as a derivation. Do not describe this as "no compilation in the agent VM".
- Evaluation stays in the guest (`--eval-store auto`). The guest sends the derivations and their inputs, the project's source included, to the team store, so private source lands there and falls under that store's retention and GC.
- Outputs stay remote until copied back, and anything the guest runs must be copied in. The guest saves build compute and build-time dependencies, not its runtime closure.

**What nix-grpc-store does here.** Read from its source at the pinned revision on 2026-10-21, not run (see Source):

- **Roles.** Three nested roles: `read-only` < `write` < `trusted`. An RPC is allowed when the caller's role reaches the RPC's minimum (`src/daemon/acl.hh`).
  - `read-only` queries paths and fetches NARs.
  - `write` adds imports and builds. Its imports are always signature-checked, whatever the client asks or however trusted the daemon's own uid is (`AddMultipleToStore` in `src/daemon/main.cc`). So a `write` client can upload content-addressed paths (its `.drv` files and sources) and signed paths, never an unsigned input-addressed one. Upstream's `acl_write_role_enforces_signatures` test covers this (`tests/e2e/access.rs`).
  - `trusted` adds unsigned imports and the raw worker-protocol tunnel.
- **No isolation between clients.** Every client goes through one daemon to one nix-daemon store, as one uid. By default the daemon's store is its local nix-daemon socket (`main.cc`).
  - A `read-only` client can query, and fetch the NAR of, any path whose name it knows; there is no ownership check.
  - Listing every path exists only through the trusted tunnel.
- **Identity.** A client is its certificate's CN, matched against ordered `--allow pattern=role` glob rules: the first match wins and no match is denied (`acl.hh`, `src/logfmt.hh`). One `--client-ca` per daemon.
  - No revocation-list option was found (`src/daemon/options.cc`).
  - With no rules and no client CA, every caller is `trusted` (`acl.hh`).
  - On builders, the NixOS module makes the daemon a trusted Nix user (`nixos/common.nix`, `extra-trusted-users` when `builder`), although the README says its user is untrusted by default.
- **Signing.** The daemon has no signing option. Outputs are signed only by the builder nix-daemon's own `secret-key-files`.
- **Sandbox.** The daemon does not set the sandbox; it overrides only `builders` and `timeout` (`src/daemon/backend.cc`). The sandbox is the builder nix-daemon's setting.
- **Garbage collection.** Clients cannot run it (`src/client/store.hh` refuses it), and there is no GC-root RPC. A build's inputs and outputs are rooted only while its RPC runs; after that, retention is the builder's own GC policy.

**Client identity.**

- The guest needs the plugin-enabled Nix client pinned in section 1, either through `plugin-files` or the wrapped Nix. Shipping it changes the guest image, so it comes after the spike, as a deliberate image change.
- The guest also needs an mTLS client certificate. Issue it per machine at runtime, the way hearth-host already writes and removes each machine's SSH CA and principals files. Never bake it into an image or template; milestone B already excludes credentials from templates.
- Each team domain gets its own client CA, trusted only by that team's daemon. Roles match on CN alone, so a single bundle holding two teams' CAs would let a CN rule match across teams. CNs name the machine (for example `machine-<id>`), and the rules are explicit.
- The certificate is bound to one team domain and is short-lived. No revocation list was found, so revocation means expiry, plus no renewal once the machine is deleted or its owner leaves the team. Removing the file from the guest does not revoke it, since a person with a shell may have copied it. Everyone with a shell in the guest, the agent included, can use it, so it carries the machine's authority and no more.
- At most the `write` role; never `trusted`. GC is not offered to any client.

**Tenant isolation limits.**

- Roles gate operations; they do not separate tenants. Isolation comes from separate domains: one daemon, store, builder pool and signing key per team. A team A certificate must not reach team B's daemon at all, rather than reach it with a lesser role.
- Store paths are not secrets. Within a domain, a client can fetch any path it can name or compute, including teammates' outputs. Across domains this is why nothing is shared.
- Deployment must check every team daemon's configuration and refuse:
  - a missing client CA or a missing explicit rule list (with neither, every caller is `trusted`);
  - `--allow-anonymous`;
  - any rule granting a guest CN `trusted`.
- Builds run tenant-controlled code on the builder. Require the Nix sandbox on the builder's nix-daemon, with no relaxed-sandbox exceptions; nix-grpc-store does not enforce it. Fixed-output derivations get network access by design, so the builder's network must not reach the control plane, hosts, other teams' builders or internal services. A builder shared across teams would give every team's fixed-output derivations a path to the others: dedicate builders per team domain, or prove per-build isolation before sharing one.
- Quotas per team domain (concurrent builds, build time, store size), so one team's builds cannot starve another's or the platform image builds.

**Cache trust limits.**

- An input-addressed store path cannot be checked against its contents; a substituted path is trusted only by its signature. A signature therefore says which builder made a path from which derivation, not that the derivation was benign. Within a team, that is the trust members already share through their repositories. Across teams, there is none.
- The builder's nix-daemon signs what it builds with the team key (`secret-key-files`), and that key never leaves the builder.
- A publication to the team's binary cache is signed again when it is copied, every path in its closure including content-addressed sources and `.drv` files, which `secret-key-files` leaves unsigned: `nix copy --to 'file://DIR?compression=none&secret-key=KEY'` on the builder. The cache refuses an unsigned path of any kind (`docs/decisions/build-cache.md`, owner decision 2026-11-23). Not yet tried on a builder.
- The guest trusts the team key, the platform key for base content, and the public cache keys it already trusts. Substituted paths keep their original signatures. Copies into the guest require signatures (`require-sigs`), so an unsigned or wrongly signed path is refused before it reaches the guest store. The platform domain serves guests read-only only while it holds nothing private.
- Uploads cannot poison the cache: `write` imports are signature-checked, and guests hold no key the builder trusts.
- The remaining path for a guest to place a path others substitute is a derivation whose declared output path is not the one its contents determine. The spike must prove that such a `.drv` is refused at upload or at build. Nix is expected to check this when it registers a derivation, but this pass did not read Nix's source.
- Content-addressed derivations would let a receiver check a path by its content, but they are experimental in Nix; do not rely on them.

**Outage and retention.**

- Offload is opt-in per machine. With the builder down, an in-guest build fails with a clear error, or builds locally where the person chose that. It never blocks machine start, stop, persistence or clone.
- A build is complete in the guest only once its outputs are copied in and verified, not when the RPC succeeds.
- Nothing roots an output after its build RPC returns, so the guest copies outputs right away. If an output was collected before the copy, the guest rebuilds it rather than reporting the build done. The builder's GC policy keeps recent paths for a minimum age.

Acceptance, in a NixOS guest on a named host:

- A synthetic derivation and a real package build on the team builder (no build process in the guest; the build in the builder's log) and copy back verified.
- Refused:
  - an unsigned path;
  - a path signed by another team's key;
  - another team's certificate, for querying, building and fetching a known path;
  - an expired certificate, or one not renewed after access loss;
  - an upload of an unsigned input-addressed path under a name another guest will substitute;
  - a `.drv` whose declared output path its contents do not determine.
- The deployment check refuses a team daemon without a client CA or explicit rules, one with anonymous access, and one whose rules grant a guest `trusted`.
- A fixed-output derivation on the builder cannot reach the control plane or a host.
- An output collected before its copy is rebuilt, not reported done.
- With the builder stopped, existing machines start, stop and clone, and an in-guest build fails clearly or falls back as configured.
- No certificate or key appears in an image, template, manifest or log.
- Every refusal guard has a regression demonstrated to fail without it.

## Source

[Mic92/nix-grpc-store upstream installation, direct-build, TLS and access-control documentation](https://github.com/Mic92/nix-grpc-store), with package expressions reviewed at pinned revision `199d78a4a8d45b480acde25f4a191e6034f94c5d`. Nix evaluated those expressions through the isolated operator flake; no upstream binary, daemon or test was run. Upstream states direct builds support `--store grpc://… --eval-store auto`; outputs remain remote and require explicit transfer. Its `write`, `read-only` and `trusted` roles do not establish per-team data isolation.

Section 7's findings come from reading these files at the same revision on 2026-10-21; nothing was built or run:

- `src/daemon/acl.hh`, `src/daemon/main.cc`, `src/daemon/options.cc` and `src/daemon/backend.cc`;
- `src/logfmt.hh` and `src/client/store.hh`;
- `nixos/common.nix` and `tests/e2e/access.rs`.

The README disagrees with the code in two places, and the code was taken as authoritative:

- it calls GC a trusted operation, but the client refuses it;
- it says the daemon's user is untrusted by default, but the NixOS module trusts it on builders.
