# Hearth as a product: the path

**Status:** plan, 2026-11-23. It puts work that other plans already describe
into an order. It adds no new design. Decisions marked as open are the
owner's.

**Revised 2026-11-26.** The owner chose hosting first: one
nested-virtualization VM per customer, from the cheapest provider that
passes a gate run, with a free beta before paid hosting. Decisions H-1 to
H-21 are in [decisions/hosting](../decisions/hosting.md), entry 2026-11-26.
The phases below follow them.

**What "a product" means here.** Someone other than us can:

- get Hearth running, on their own server or on ours;
- use it every day;
- recover it when something breaks;
- pay for it, where we host it.

The work is already written down. This plan orders it into phases, each
with a test for done. It draws on:

- [implementation-completion](implementation-completion.md), workstreams
  C02, C07, C12, C13, C14, C16 and C17;
- [hearth-cloud](hearth-cloud.md);
- [decisions/hosting](../decisions/hosting.md).

## Where things stand

| Area | State | Evidence |
|---|---|---|
| Machines and the agent | Built: persistent machines (stop/start, resize, clone) and durable agent threads, with a console and a CLI. The full client journey is not qualified. | C13 |
| x86_64 qualification | On a **nested-virtualization** VM, the slice-1 smoke passed after PermutationResearch/hearth#28 and #29. Both C02 steps passed at `30f993f2`, with two workarounds that #29 later turned into documented install steps. They have not been rerun on the merged code. Physical hardware and NixOS have not been run. | [real-stack-gate-2026-11-23](../verification/real-stack-gate-2026-11-23/README.md) |
| Fail-closed qualification | `--qualify` on the preflight and the smoke fails closed (merged in PermutationResearch/hearth#31). A nested VM passes only as a registered type with committed evidence, or as a labelled candidate run; the registry is empty. | `scripts/gate-host-preflight.sh`, `docs/verification/qualified-vm-types.json` |
| Install | A manual runbook. There is no installer. | [real-stack-host](../operations/real-stack-host.md), C16 |
| Model gateway | Its grants, accounting, proxy and meter are built as components. Production ingress is not wired. | C07, [hearth-cloud](hearth-cloud.md) |
| Egress | A per-machine proxy with an allowlist: exact names or `*.name`. Private ranges stay blocked. | [guest-egress](../decisions/guest-egress.md) |
| Budgets | A monthly limit per team and per person. With no limit set, the gateway refuses. | `crates/hearth-control/src/gateway_accounting.rs` |
| Approvals | Grants can be `Auto` or `AllowRule`, or need a person's decision. There are no ready-made profiles, such as a solo developer's. | `crates/hearth-approval` |
| Billing | Per-minute metering and monthly statements per team are built. There are no payments. | [billing](../operations/billing.md), hearth-cloud §3 |
| Operations | Backup and restore scripts are proven on disposable pools only, with full streams and no incrementals. The upgrade rules are written, but no upgrade drill has run. | C14, [backup-and-restore](../operations/backup-and-restore.md), [upgrade-and-rollback](../operations/upgrade-and-rollback.md) |
| Repositories | Ordinary machine tools and worktrees exist. The forge broker has not been started. | C12 |
| Hosted multi-tenant | Organisations, sign-up, payments and support are designed. Nothing is built. | [hearth-cloud](hearth-cloud.md) |

## Claims: measured, reported or not yet

A claim goes into an explainer or marketing text only as its status allows:

- **Measured:** it ran and the log is committed. Say where it ran.
- **Reported:** code or design, with tests at most. Say "designed" or
  "implemented", never "proven".
- **Not yet:** it does not go in.

| Claim | Status | Evidence |
|---|---|---|
| A machine keeps its disk, name and address through stop and start; it can be resized; a clone gets its own data, address, machine-id, host keys and certificates; a crashed VMM is detected and its TAP removed | **Measured** on the nested GCE VM, not physical hardware | Gate logs [17](../verification/real-stack-gate-2026-11-23/logs/17-smoke4-after-stop-fix.log) and [18](../verification/real-stack-gate-2026-11-23/logs/18-smoke5-stop-fix-final.log) |
| On x86_64 a stop is clean: no SIGKILL, and the VMM exits 0.45–0.62 s after `SendCtrlAltDel` | **Measured** there | Gate [log 19](../verification/real-stack-gate-2026-11-23/logs/19-diag-ctrl-alt-del.log), log 18 |
| A killed filesystem helper blocks disk writers until a reboot and reconcile | **Measured** at `30f993f2` with the workarounds; not rerun on the merged code | Gate logs 14 and 15 |
| A running machine's synced data survives a host reboot | **Measured** at `30f993f2` with the workarounds; not rerun on the merged code | Gate logs 14 and 15 |
| A machine accepts only certificates that name it | **Measured** for a certificate naming a different machine | Gate logs 11, 17 and 18 |
| Another person's certificate cannot open your machine | **Not yet** tested | — |
| A missing helper account is refused before any disk is taken; the preflight catches a missing account or anchor | **Measured** on the gate VM | Gate [log 23](../verification/real-stack-gate-2026-11-23/logs/23-provisioning-verify.log) |
| One microVM per machine, with its own kernel | **Measured** (each machine is one Firecracker VMM) | Gate logs |
| One microVM per *agent* | **No.** Agent threads run their tools inside the person's machine | `BRIEFING.md` |
| An agent thread runs as the person who started it (their own Unix account) | **Reported** | `ARCHITECTURE.md` |
| Outbound traffic goes only through the egress proxy's allowlist; private ranges are blocked; with egress off there is no route | **Reported,** with unit tests and red proofs (`egress-*`). Not exercised on a real host in the gate | [guest-egress](../decisions/guest-egress.md) |
| Provider keys stay at the gateway; a guest gets a short-lived grant | **Reported:** components built, production ingress not wired | C07 |
| Every person and team always has a budget limit; with none set, the gateway refuses | **Reported,** with a test (`missing_limits_fail_closed_and_only_team_owner_sets_audited_limits`) | `crates/hearth-control/src/gateway_accounting.rs` |
| The journal is tamper-evident | **Reported:** hash-chained (`prev_hash`, `hash`), not signed | `migrations/0027_integrity_chain.sql` |
| Journals conform to the approval model | **Reported:** a gate and tests check a journal recorded in a test, and hand-made bad journals. No committed run log here, and no production journal yet | `scripts/gate-approval-conform.sh`, [traces](../formal/traces/README.md), [approval-path](../verification/approval-path.md) |
| A thread recovers from its journal after a crash | **Reported;** not run on a real host | Phase 3 |
| Boot time per machine; tokens per correct answer | **Not yet** measured | — |
| Qualification of a hosted provider and VM type | **Not yet** run | Phase 0 |
| Qualification on physical hardware | **Not yet** run, and not on the hosted launch path (H-4) | — |

## Which hosts can run Hearth

A Hearth host needs:

- x86_64;
- a working `/dev/kvm` (Firecracker has no fallback);
- root;
- ZFS;
- systemd 257 or later;
- reboots under our control.

These cannot run it:

- **Containers,** including sandboxed agent containers. `/dev/kvm` is
  root-only there, and there is no ZFS module, no systemd of their own and
  no kernel reboot. They are good for builds, unprivileged tests and
  research.
- **Contabo Cloud VPS.** Their docs: "Nested virtualization is not supported
  on any VPS plan family" (docs.contabo.com/docs/servers-hosting/vps/).
- **Hetzner Cloud.** Their FAQ: "No, this is not possible on cloud server"
  (docs.hetzner.com/cloud/servers/faq/).

These are the hosted host type (H-4):

- **Nested-virtualization VMs.** A GCE n2 VM ran the 2026-11-23 gate. Contabo
  Cloud VDS states nested virtualization is supported, which nobody has
  verified. Each provider and VM type qualifies by its own gate run (H-6).
  Neither kind can qualify a physical host.

These can run it fully, but are not on the hosted launch path:

- **Bare metal.** For example Hetzner's EX44: Intel i5-13500, 64 GB,
  2×512 GB NVMe, €59 a month excl. VAT, no setup fee, no minimum contract
  (hetzner.com/dedicated-rootserver/matrix-ex, read 2026-11-23). As far as we
  know, Hetzner's dedicated servers are in Germany and Finland only.

## Phases

Each phase ends with a test. A phase is done when its test passes, and
evidence goes to `docs/verification/`.

### Phase 0: qualify hosted VM types (C02)

- `gate-host-preflight.sh --qualify` accepts a nested VM only as a
  registered type with committed evidence (`--vm-type ID`), or as a type's
  labelled first run (`--candidate`), and still fails any other virtualized
  host (H-6). Built with red proofs, tested on macOS with stub commands;
  not yet run on a Linux host. See
  [qualified nested VM types](../operations/real-stack-host.md#qualified-nested-vm-types).
- On candidate providers in North America and in Europe, cheapest first,
  rent one VM of the launch size, 8 vCPU / 16 GB (H-7), and run:
  - `gate-host-preflight.sh --qualify --vm-type ID --candidate`;
  - `smoke-slice1.sh --qualify` with the NixOS pair;
  - both C02 steps on the merged code: a killed filesystem helper, and a
    controlled reboot, checking that the anchor unit comes back after it.
- Run the unprivileged tests on Linux: `cargo test -p hearth-host` and
  `scripts/test_*.py`. A build container can do this.

**Done when** each region has at least one provider's VM type with a
passing run committed, and failures elsewhere are recorded as findings. The
cheapest passing type in each region becomes its hosted host (H-5).

### Phase 1: a one-step install and the guest images (C16)

Turn [real-stack-host](../operations/real-stack-host.md) into one command
that is safe to run twice. It does what the runbook says:

- packages, without recommends;
- Firecracker and the jailer;
- the fixed appliance;
- the `hearth-fs` account;
- `hearth-jail-anchor.service`;
- `/etc/hearth/host.env`;
- the pool;
- and at the end, `gate-host-preflight.sh --qualify`.

Build both guest images for x86_64 and boot them on a qualified VM type
(H-20):

- our own Ubuntu 24.04 image with Git, Rust, Node, Python and TypeScript,
  replacing Firecracker's CI rootfs;
- the NixOS guest from `images/nixos`, built and booted on aarch64 only so
  far.

NixOS host packaging in `deploy/nixos` moves to the self-hosted offering
(Phase 7).

**Done when** a person who did not write the installer turns a clean
qualified VM into a working Hearth with it, and machines boot from both
images. This is C16's "independent operator clean install".

### Phase 2: our own instance and the first-run journey (C13)

Run a hosted instance for ourselves on a qualified VM type. Every upgrade
reaches it first (H-14). Before the journey, add:

- the GitHub App broker, the minimal slice of C12 (H-19);
- egress on, with the starter list (H-18);
- Auth0 sign-in, with a customer's own OIDC issuer as the alternative (H-9);
- the customer admin as console operator, on a VM where we keep root (H-8).

Then walk C13's journey end to end:

- log in;
- open a repository;
- connect;
- let the agent edit;
- approve exactly what it proposes;
- verify independently;
- reconnect, share and revoke;
- stop and start.

Fix what breaks along the way.

**Done when** that journey passes on our instance, with a private
repository cloned and pushed through the broker.

### Phase 3: recover, upgrade and reboot (C14)

- Backups that leave the VM, encrypted with a key we hold: a weekly full
  plus nightly incrementals (H-13). Incrementals have to be built first.
- A restore onto a clean VM from a full backup and its chain of
  incrementals.
- An upgrade drill on a populated instance, with an automatic rollback
  (H-14).
- A reboot in the customer's window (H-15), after which threads recover
  from their journals.

**Done when** the clean-VM restore (C14), the populated upgrade drill (C16)
and the recovery after a reboot pass.

### Phase 4: automatic provisioning, billing and monitoring

- A Stripe subscription per instance at a flat monthly price per size, and
  a 100% coupon for the beta (H-11, H-21).
- From the Stripe event: rent the VM through the provider's API, install,
  qualify, configure sign-in, hand over. If the gate fails, retry once on a
  fresh VM, then refund (H-12).
- Cancellation and failed payment: a final backup, the VM deleted, 30 days
  to restore or export (H-17).
- Monitoring that alerts the owner (H-16).

**Done when**, in both regions, a test order runs with nobody involved: paid
with the coupon, provisioned, used, cancelled, then restored from its final
backup. A forced gate failure ends in one retry and a refund.

### Phase 5: a free beta

Five outside customers for two months, in both regions, entering through the
Stripe checkout with the coupon (H-21). Support is by email, next business
day (H-16).

- Requires the product name and the domain for instance addresses.
- Every failure is recorded as a finding.

**Done when** the two months end with every failure recorded as a finding.
Billing starts on its own as the coupons end.

### Phase 6: paid dedicated hosting

Open sign-up at the flat monthly price ([decisions/hosting](../decisions/hosting.md)).
Beyond Phases 0 to 5 it needs:

- support and incident response (hearth-cloud §7);
- export and deletion (§8);
- terms and privacy.

**Done when** a first paying customer is served end to end: ordered,
provisioned, used, billed, supported and exported.

### Phase 7: shared hosting, and self-hosted

**Shared hosting:** several customers' machines on one host, under
organisations (hearth-cloud §1) and fleet operation (C17). It starts only
after:

- a review of isolation between customers on one host;
- C17's drills;
- measured unit economics. C17 says: "before any price promise".

**Self-hosted** (H-1): opened once hosting runs well. Finish NixOS: package
a pinned fixed appliance in `deploy/nixos` ([nixos](../operations/nixos.md)),
so a NixOS image can serve as the installer. Then run a closed beta of
self-hosters with the installer and direct support from us.

## Decisions for the owner

Decided 2026-11-26: whether to host, which offering comes first, the host
type, the regions and the beta. See [decisions/hosting](../decisions/hosting.md).

| Decision | Needed before |
|---|---|
| The name: "Hearth" is a working codename with trademark risk. Hosting also needs a domain for instance addresses. | Phase 4 |
| The monthly price for the 16 GB size | Phase 4: the Stripe subscription needs it, and billing starts on its own when the beta ends |
| How to describe the license: MIT with the OpenAI/Anthropic rider is source-available, not OSI open source. `BRIEFING.md` still says "open-source" and "No license yet". | Self-hosted (Phase 7) |
| Shared-hosting prices, by team quota | After C17's unit economics |

## Not in this plan

- **Designs already written:** organisations, sign-up, payments, attached
  hosts and connectors ([hearth-cloud](hearth-cloud.md)); fleet, HA and
  regions (C17, and
  [gap closure](2026-10-18-shipping-and-overalls-gap-closure.md) P3).
- **C07's production ingress.** Not needed while customers bring their own
  model keys (H-10).
- **Dates and prices.** This plan gives an order, not a schedule.
