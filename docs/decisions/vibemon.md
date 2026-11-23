# Slice 0: Vibemon as Hearth's VM layer

**Status:** decided by the owner, 2026-11-03: **borrow specific pieces; keep Hearth's Firecracker host.** Vibemon is not adopted as the VM layer. Slice 1 proceeds on Hearth's own host and egress design. Hearth owns Postgres, journal, approvals, gateway, agent policy and lifecycle authority.

## Evidence and limits

- **Hearth:** `/Users/cno/hearth` at HEAD `96164af90ef3d8604bc3520803d97caed405afa5`, including uncommitted changes (`crates/hearth-host`, `images/nixos/guest.nix`, untracked `docs/plans/guest-egress.md`). Working-tree assessment; not a claim those changes are integrated or deployed.
- **Vibemon:** source pinned at `94642bcb8cad5e5b44d7844b8377ac5da5fed31a` (2026-10-29, upstream HEAD when checked on 2026-11-03). First commit 2026-06-26; 502 commits. Statements below cite pinned source paths unless marked as documentation. An earlier draft of this record relied on an unpinned web rendering that described a MySQL store; that was wrong for this pin and is removed.
- **Runtime:** one network-free VMM diagnostic on `fcnest` (see "Approved fcnest experiment"). No Hearth-controlled Vibemon sandbox, benchmark, security probe or credential test was run.

## The first fact: Vibemon is a different VMM, not a Firecracker wrapper

Vibemon's `vmm/` is its own virtual machine monitor, about 50,000 lines of Rust on `kvm-ioctls` with HVF (macOS) and WHP (Windows) backends (`vmm/src/hv/{kvm,hvf,whp}`), its own virtio devices (`vmm/src/virtio/`) and its own snapshot format (`vmm/src/snapshot/mod.rs`). It does not use Firecracker. "Use Vibemon's node/vmm as the VM layer" therefore means replacing Firecracker and its jailer — the most exercised, separately audited part of Hearth's isolation boundary — with a four-month-old VMM. That, more than any feature gap, decides the recommendation.

## Feature map

| Hearth capability | Classification | Evidence |
|---|---|---|
| Firecracker jailer, per-slot UID/GID | **Hearth-only in practice** | Hearth runs a same-version jailer with distinct per-slot identities and no unjailed fallback (`crates/hearth-host/src/jail.rs`). Vibemon has a namespace/pivot-root jailer with cgroups (`vmm/src/jail.rs`, `--jail`), but the node never passes `--jail`: `node/src/vm/argv.rs` emits nothing (default), a UID/GID drop (`--vmm-user`), or `--no-sandbox` when the node runs as root without `--vmm-user` (`node/src/lib.rs:98-100`). Static evidence; no runtime isolation test. |
| cgroup limits | **Gap** | Hearth sets host `memory.max`, `memory.swap.max=0`, `pids.max` per VM (`jail.rs`). Vibemon's per-VMM cgroups live in the `--jail` path the node does not use; the node's capacity caps are scheduling limits (`--max-vcpus`, `--max-memory-mb`). |
| ZFS zvols and clones | **Hearth-only** | No ZFS code in Vibemon. It uses its own block images, disk overlays and disk snapshots (`vmm/src/{block_image,disk_overlay,disk_snapshot}.rs`, `node/src/artifacts/copy.rs`). Consuming a Hearth zvol as writable root, with discard and clone semantics, is unproven. |
| vsock | **Gap** | No vsock device in Vibemon. Host↔guest control is its guest agent (envd) over its own channels and node-side TCP tunnels (`node/src/gc4/`, route `/sandboxes/{id}/tunnel/{port}`). Hearth's host-initiated SSH over vsock would need an adapter. |
| Nix guest | **Gap** | Vibemon boots its own kernel and initramfs with envd; templates come from OCI images (`node/src/oci/`, `templates/`). Booting Hearth's NixOS image under it is unproven. |
| `expose_port` | **Transport exists; governance Hearth-only** | Node tunnel route plus driver ingress reach guest ports. Hearth's signed-in, time-limited, revocable preview and its journal stay Hearth's. |
| Guest egress | **Different design** | See "Egress". |

Hearth citations: `crates/hearth-host/src/{jail.rs,firecracker.rs,vsock.rs}`, `crates/hearth-host/src/host/images.rs`, `images/nixos/guest.nix`, `docs/plans/{guest-egress,machine-aware-tools}.md`. These show code presence, not a fresh Linux acceptance run.

## State ownership and the smallest adapter

Vibemon's durable system of record is driver Raft KV under `db/…` (pinned `ARCHITECTURE.md`, `docs/src/get-started/quickstart.md`). The node role is narrower than "everything goes through Raft":

- `vmon serve --role node` always starts the cluster layer (gossip and a cluster secret, `src/serve.rs`), so a node is a cluster member even without a local driver.
- Inside the node, every KV use in the sandbox manager is gated by `portable()`, which needs both an object store and a KV (`node/src/sandbox/mod.rs:450`). KV is used for portable pause: remote ownership compare-and-set, upload, remote removal and the `sbx/<id>` route. The CI cache also uses it (`node/src/ci_cache/`).
- Local lifecycle — `POST /sandboxes`, delete, pause, resume, snapshot, network update, metrics, logs, processes and tunnels (`node/src/server.rs:178-192`) — does not touch KV.
- The node keeps its own per-sandbox metadata on disk under its data directory (`SandboxMeta`).

So **yes, Hearth could drive a node's local HTTP API from Postgres and the journal without a driver, if it gives up portable pause.** The smallest adapter:

1. Run one node per Hearth host, bound to a host-local socket or loopback, authenticated with its cluster secret, with no peers to join.
2. Hearth journals each desired operation, calls the node with a stable sandbox ID, records the observed result, and reconciles node metadata against Postgres after either side restarts. Node metadata is a cache Hearth overwrites, never an authority.
3. No object store configured, so `portable()` is always `None` and no KV path runs.
4. Portable pause, if wanted later, needs a Postgres implementation of the node's KV operations with the same compare-and-set, owner and deletion-fence semantics, and object-store generations published only after Hearth's durable decision.

This answers the state question. It does not change the recommendation, because the adapter would sit on top of a VMM Hearth does not want to adopt (above). Running a stock driver alongside Postgres would create a second operational authority; do not.

## Credentials

- **S3 mounts:** pinned source confirms the documented design. Every S3 mount is a remote virtio-fs device served by a per-sandbox proxy on the node; "Credentials stay on the host; the guest only sees FUSE" (`node/src/s3fs/mod.rs`). Portable-pause S3 credentials are node configuration.
- **Guest environment:** `CreateSandbox` carries caller-supplied `env_vars` and process `envs` into the guest (`node/src/api.rs`). Anything a caller puts there reaches the guest. Under a Hearth adapter, Hearth decides what is passed, so its brokered credential policy keeps applying.
- **Metadata endpoint:** the egress policy always denies private ranges including `169.254.169.254` unless exempted (`node/src/egress/policy.rs`, test `private_ranges_are_always_denied_unless_exempt`).
- **CI runner:** the GitHub App credentials stay on the driver. Only a repository-scoped, single-use JIT runner config enters the guest, in `VMON_CI_JITCONFIG`, which the start wrapper unsets before `run.sh` so jobs do not inherit it (`driver/src/ci/gate.rs`).

Conclusion: no provider credential enters the guest on the paths inspected, provided the caller does not pass one in env. That is a source reading, not a test; a guest-side read test is still needed before relying on it.

## Worth borrowing either way

- **Warm fork from a running snapshot.** Vibemon snapshots RAM and device state into generation files (`vmstate.<gen>.bin`, `memory.<gen>.bin`) and boots forks from them (`Boot::Fork`). Hearth's ZFS clone copies disk, not a running kernel. Mapping: a warm template = ZFS snapshot of the disk plus a Firecracker snapshot of memory taken at the same point. Firecracker already supports memory snapshots, so this is borrowable without Vibemon. Prerequisites: entropy reseed and identity reset on restore, and a journal boundary for "forked from template T at generation G". Fits slice 5 runner start-up and later checkpoints.
- **Portable pause/resume.** Local pause commits first; object-store upload runs in the background and ownership moves by compare-and-set (`node/src/paused_store`, `lazy_resume.rs`). Mapping: `zfs send` of the paused snapshot to object storage, with ownership and fencing in Postgres. Later resilience work; matters for the optional second box (OVH).
- **E2B compatibility.** Upstream claims unmodified SDK suites pass; `docs/src/reference/e2b-compat.md` lists gaps (for example no Firecracker MMDS). A Hearth-owned E2B facade over its own host could reuse that matrix. Not tested here.
- **GitHub runner (`driver/src/ci/`, 5,386 lines).** Directly useful for slice 5:
  - The webhook only verifies `X-Hub-Signature-256` (HMAC-SHA256, constant-time) and records the job; a leader controller decides later (`webhook.rs`, `controller.rs`). This is the same shape as slice 4's triggers table.
  - JIT runners are repository-level, so GitHub may hand a runner **any** queued job whose labels match, including one Vibemon refused. Vibemon installs an in-guest `ACTIONS_RUNNER_HOOK_JOB_STARTED` gate that fails closed and stops the VM on a wrong repository or a public-repository actor not on the allow list (`gate.rs`). Slice 5 needs the same gate; the spec does not mention it.
  - Labels, linked team, public-repository policy, debug hold, idle and runtime caps, and a node-side GitHub results-cache endpoint (`labels.rs`, `cache.rs`).
  - Mapping to Hearth: webhook → slice 4 trigger row; boot from a ZFS clone of the Nix runner image (or a warm template); JIT config through the gateway, never logged; destroy VM and zvol; per-second usage rows in Postgres. ZFS snapshots replace their CI cache for dependencies.

## Egress: proposed changes to the spec

Vibemon on Linux redirects TCP with iptables `REDIRECT` into a transparent proxy that applies domains (via Host or SNI), CIDR allow/deny, always-denied private ranges, SOCKS5 `egressProxy` and HTTPS header `rules` through a MITM with a per-node CA, plus a per-TAP UDP/ICMP CIDR filter; policy changes apply live through `PUT /sandboxes/{id}/network` (`node/src/egress/{mod,linux,proxy,mitm,policy}.rs`). Hearth's `guest-egress.md` chooses the opposite on purpose: explicit proxy, no forwarding, no SNI parsing, no certificate in the guest, TLS untouched (E-2, E-4).

Keep Hearth's model. Spec changes:

1. **Say what slice 1 rejects.** E2B `allowInternetAccess`, `allowOut`/`denyOut` CIDRs, transparent TCP, UDP/ICMP, SOCKS5 and header `rules` are unsupported, and a future E2B facade must refuse them, not accept and ignore them.
2. **Define live changes.** The spec does not say whether an allowlist change or revocation affects open CONNECT tunnels and cached DNS answers. State it (recommend: revocation closes matching open tunnels and flushes answers, journaled as one event), with fail-closed behaviour and an audit event.
3. **Adopt Vibemon's always-deny list as a test vector.** Its private-range test denies `10.1.2.3`, `100.64.0.1`, `127.0.0.1`, `169.254.169.254`, `172.31.255.255`, `192.168.1.1`, `::1`, `fd00::1`, `fe80::1` and IPv4-mapped `::ffff:10.0.0.1` even under an allow-all rule. Add these to Hearth's resolve-and-pin tests.
4. **State compatibility limits** for software that ignores proxy variables, raw TCP/UDP and IP literals, and test DNS logging and proxy enforcement separately.
5. **Keep Hearth-only requirements:** per-request machine and person attribution, quotas, denial journal events, operator-only allowlist.

## Risks

- **New VMM:** adopting means trading Firecracker for a 50k-line VMM first committed on 2026-06-26. Upstream's `SECURITY.md` says no stable release. This is the deciding risk.
- **Default isolation is weaker than Hearth's:** a root node without `--vmm-user` runs the VMM with `--no-sandbox`; `--jail` is never used by the node.
- **Privilege:** Linux TAP networking and iptables redirection need root or `CAP_NET_ADMIN`; the node also manages a MITM CA key.
- **Single vendor, fast-moving interfaces:** upgrade and fork-maintenance cost. Popularity figures (an earlier fetch showed about 101 stars) say nothing about security.
- **License:** core MIT (Stencil Labs, 2026), with Apache-2.0 E2B-derived material (`LICENSE-APACHE`) and `THIRD-PARTY-NOTICES.txt`. Borrowing code keeps those notices; borrowing ideas needs nothing.
- **Snapshot coupling:** RAM snapshots persist secrets and raise compatibility and split-brain questions; a local pause is not a replicated one.

**Decision (owner, 2026-11-03):** keep Hearth's Firecracker host, egress design and Postgres authority. Borrow, as Hearth implementations: warm template fork (Firecracker memory snapshot + ZFS clone), the slice 5 webhook-record-then-decide shape and fail-closed in-guest job gate, the private-range test vectors, and the E2B compatibility matrix for a possible facade. Revisit replacement only if Firecracker becomes a blocker that Vibemon specifically removes, and only after an approved like-for-like comparison.

## Approved fcnest experiment, 2026-11-03

**Outcome: the requested Hearth-controlled comparison is incomplete.** The owner approved a prototype and selected the local `fcnest` development VM. Its first session stopped after Lima's host agent received SIGINT; the cause is unknown. The owner approved restart. After restart, the pinned sources and test artifacts remained in `/home/cno.guest/hearth-vibemon-slice0-20261103` inside the VM.

- Pinned Vibemon built in release mode with one job. Binary SHA-256 `1b1aee8bfa714699e8554957693be64bf9609f3e6e68cfd95fdb6d000240e1b9`. Hearth was copied from clean commit `96164af90ef3d8604bc3520803d97caed405afa5`; the shared checkout's uncommitted changes were not included.
- `fcnest`: nested ARM64 KVM, Linux 6.8.0-134-generic, 4 vCPUs, 4 GiB, systemd 255. `sudo systemd-run --quiet --wait --collect --property=PrivatePIDs=yes /usr/bin/true` returned exit 1, `Unknown assignment: PrivatePIDs=yes`. The pinned Hearth host filesystem helper requires that property (systemd 257+), so its image import/boot path cannot run as designed here. Do not remove the isolation property or treat a historical run on another host as a same-host baseline.
- A **direct, network-free VMM diagnostic** — not a Hearth-controlled sandbox and not a comparison — booted the pinned Vibemon test kernel/initramfs with 1 vCPU, 256 MiB, default process filters, UID 501 and the existing KVM group. It paused, wrote a local memory snapshot, resumed, forked that snapshot and observed the guest's restore marker. One successful sample: cold boot to guest marker 2,211.95 ms; pause RPC 0.44 ms; snapshot RPC 342.84 ms; resume RPC 0.35 ms. The fork-to-marker observation (3,222.45 ms) includes an intentional three-second guest sleep and **is not a fork-latency measurement**. Operations, readiness boundary, guest and isolation differ from Hearth's NixOS/ZFS/control-plane path; no median, p95 or comparison follows.
- The first launch failed because root with filters requires a sandbox UID/GID; a second failed on socket-parent ownership; a third returned permission denied. The fourth used separate private socket and snapshot directories and KVM group 993 and succeeded without changing device permissions. Artifacts, including failures, are under `diagnostic-vmm*` in the VM directory. No `vmon`, Firecracker, Cargo or rustc processes remained at cleanup. No provider credentials were supplied; there is no object-store or cross-node result.
- Vibemon test kernel SHA-256 `69d1b1235381ec50f1b45cf771a7dff4a9013d452833ab34682d6283e2114010`; generated initramfs SHA-256 `8c83e3f97a6fd14849beb2a71c611aa57fb850925c99cee594f8d642f2aa37db`. Official Firecracker 1.17 ARM64 archive matched its published checksum `e351ebe4f7a16b5873bbd51005d2e6767103cff4d5ebc829df2d3f95a93e2256`; it was not run. ZFS user utilities were extracted privately, not installed system-wide.

**If the owner still wants numbers:** use an isolated Linux/KVM host or VM with systemd 257+ and Hearth's appliance and image (fcnest needs an upgrade, or use CNO with approval). Compare Hearth cold create/boot with Vibemon create, and a Firecracker memory-snapshot restore with Vibemon fork — like for like, paired samples, isolation settings disclosed. A direct `vmon vmm` run is not evidence of Hearth control.

## Notes for the plan

- `docs/BRIEFING.md` still lists slice 5 as "repos and sharing"; the owner's 2026-11-03 plan makes slice 5 the GitHub Actions runner. Reconcile BRIEFING when the plan is accepted.
