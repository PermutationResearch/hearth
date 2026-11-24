# Hearth as a product: the path

**Status:** plan, 2026-11-23. It puts work that other plans already describe
into an order. It adds no new design. Decisions marked as open are the
owner's.

**What "a product" means here.** Someone other than us can:

- get Hearth running, on their own server or on ours;
- use it every day;
- recover it when something breaks;
- pay for it, where we host it.

The work is already written down. This plan orders it into phases, each
with a test for done. It draws on:

- [implementation-completion](implementation-completion.md), workstreams
  C02, C07, C13, C14, C16 and C17;
- [hearth-cloud](hearth-cloud.md);
- [decisions/hosting](../decisions/hosting.md).

## Where things stand

| Area | State | Evidence |
|---|---|---|
| Machines and the agent | Built: persistent machines (stop/start, resize, clone) and durable agent threads, with a console and a CLI. The full client journey is not qualified. | C13 |
| x86_64 qualification | On a **nested-virtualization** VM, the slice-1 smoke passed after PermutationResearch/hearth#28 and #29. Both C02 steps passed at `30f993f2`, with two workarounds that #29 later turned into documented install steps. They have not been rerun on the merged code. Physical hardware and NixOS have not been run. | [real-stack-gate-2026-11-23](../verification/real-stack-gate-2026-11-23/README.md) |
| Fail-closed qualification | `--qualify` on the preflight and the smoke is in review. | PermutationResearch/hearth#31 |
| Install | A manual runbook. There is no installer. | [real-stack-host](../operations/real-stack-host.md), C16 |
| Model gateway | Its grants, accounting, proxy and meter are built as components. Production ingress is not wired. | C07, [hearth-cloud](hearth-cloud.md) |
| Egress | A per-machine proxy with an allowlist: exact names or `*.name`. Private ranges stay blocked. | [guest-egress](../decisions/guest-egress.md) |
| Budgets | A monthly limit per team and per person. With no limit set, the gateway refuses. | `crates/hearth-control/src/gateway_accounting.rs` |
| Approvals | Grants can be `Auto` or `AllowRule`, or need a person's decision. There are no ready-made profiles, such as a solo developer's. | `crates/hearth-approval` |
| Billing | Per-minute metering and monthly statements per team are built. There are no payments. | [billing](../operations/billing.md), hearth-cloud §3 |
| Operations | Backup and restore scripts are proven on disposable pools only. The upgrade rules are written, but no upgrade drill has run. | C14, [upgrade-and-rollback](../operations/upgrade-and-rollback.md) |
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
| A thread recovers from its journal after a crash | **Reported;** not run on a real host | — |
| Boot time per machine; tokens per correct answer | **Not yet** measured | — |
| Qualification on physical hardware or NixOS | **Not yet** run | Phase 0 |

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

These can, for testing:

- **Nested-virtualization VMs.** A GCE n2 VM ran the 2026-11-23 gate. Contabo
  Cloud VDS states nested virtualization is supported, which nobody has
  verified. Neither kind can qualify a physical host.

These can, fully:

- **Bare metal.** For example Hetzner's EX44: Intel i5-13500, 64 GB,
  2×512 GB NVMe, €59 a month excl. VAT, no setup fee, no minimum contract
  (hetzner.com/dedicated-rootserver/matrix-ex, read 2026-11-23). As far as we
  know, Hetzner's dedicated servers are in Germany and Finland only.

## Phases

Each phase ends with a test. A phase is done when its test passes, and
evidence goes to `docs/verification/`.

### Phase 0: prove it on physical hardware (C02)

Rent one bare-metal host for a month, EX44-class, and give one agent sudo
and reboots on it explicitly.

- Run `gate-host-preflight.sh --qualify`, which needs #31.
- Run `smoke-slice1.sh --qualify` with the NixOS pair.
- Run both C02 steps on the merged code: a killed filesystem helper, and a
  controlled reboot. Also check that the anchor unit comes back after the
  reboot.
- Run the unprivileged tests on Linux: `cargo test -p hearth-host` and
  `scripts/test_*.py`. A build container can do this.

**Done when** a qualification run passes on that host and its evidence is
committed, or its failures are recorded as findings.

### Phase 1: a one-step install (C16)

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

Separately, finish NixOS: package a pinned fixed appliance in `deploy/nixos`
([nixos](../operations/nixos.md)), so a NixOS image can serve as the
installer.

**Done when** a person who did not write the installer turns a clean server
into a working Hearth with it. This is C16's "independent operator clean
install".

### Phase 2: daily use and the first-run journey (C13)

Use the Phase 0 host as a daily development environment for its month. Walk
C13's journey end to end on the installed host:

- log in;
- open a repository;
- connect;
- let the agent edit;
- approve exactly what it proposes;
- verify independently;
- reconnect, share and revoke;
- stop and start.

Fix what breaks along the way.

**Done when** that journey passes on an installed host.

### Phase 3: recover and upgrade (C14)

- Encrypted backups that leave the host.
- A restore onto a clean host.
- An upgrade drill on a populated installation, with a rollback.

**Done when** the clean-host restore (C14) and the populated upgrade drill
(C16) pass. A self-hosted user depends on those first.

### Phase 4: a closed beta of self-hosters

A few outside users run Hearth on their own servers, with the installer and
direct support from us. The owner sets the number.

- Requires the name and license decisions below.
- Every failure is recorded as a finding.

**Done when** the beta installs have run for the period the owner sets,
without an unrecovered failure.

### Phase 5: dedicated hosting

One host per customer, run by us ([decisions/hosting](../decisions/hosting.md)).
It needs:

- provisioning from order to a running host;
- monitoring;
- payments (hearth-cloud §3);
- support and incident response (§7);
- export and deletion (§8);
- terms and privacy;
- C07 complete, if Hearth holds model keys for the customer (§5).

**Done when** a first paying customer is served end to end: ordered,
provisioned, used, billed, supported and exported.

### Phase 6: shared hosting

Several customers' machines on one host, under organisations (hearth-cloud
§1) and fleet operation (C17). It starts only after:

- a review of isolation between customers on one host;
- C17's drills;
- measured unit economics. C17 says: "before any price promise".

## Decisions for the owner

| Decision | Needed before |
|---|---|
| The name: "Hearth" is a working codename with trademark risk | Phase 4 |
| How to describe the license: MIT with the OpenAI/Anthropic rider is source-available, not OSI open source. `BRIEFING.md` still says "open-source" and "No license yet". | Phase 4 |
| Whether to host at all: `BRIEFING.md` says "no managed cloud on the critical path" | Phase 5 |
| Hosted regions: Europe (Hetzner dedicated) or North America | Phase 5 |
| Prices: self-hosted (for example support plans) and hosted (by team quota) | Self-hosted after Phase 3; hosted after C17's unit economics |

## Not in this plan

- **Designs already written:** organisations, sign-up, payments, attached
  hosts and connectors ([hearth-cloud](hearth-cloud.md)); the gateway (C07);
  fleet, HA and regions (C17, and
  [gap closure](2026-10-18-shipping-and-overalls-gap-closure.md) P3).
- **Dates and prices.** This plan gives an order, not a schedule.
