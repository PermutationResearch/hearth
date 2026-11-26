# Hosting: decision log

Append-only, newest last. This log records how Hearth is offered: who owns
the hosts its machines run on, and what a customer gets. Correct an entry
with a new one rather than editing it.

## 2026-11-23 — Proposed: self-hosted and hosted offerings on one stack (not decided)

**Status: a proposal for the owner. Nothing here is decided yet.**

### The question

The owner proposed two offerings (2026-11-23):

- **Self-hosted.** People host Hearth themselves, on a server they buy.
- **Hosted.** We host it for them, "ideally just a sandboxed Debian 13 Linux
  container on x86, with 8 CPU cores and about 15 GB of memory."

### What the x86_64 gate established the same day

[real-stack-gate-2026-11-23](../verification/real-stack-gate-2026-11-23/README.md):

- **Where it ran.** On a Debian 13 cloud VM with nested virtualization (GCE
  n2-standard-4), Hearth's real stack works: KVM, Firecracker under its
  jailer, ZFS, and the libguestfs appliance.
- **What passed.**
  - The slice-1 smoke passed (29 of 29) once the two stop fixes were in
    (PermutationResearch/hearth#28).
  - The C02 steps passed: a killed filesystem helper, and a controlled
    reboot.
- **What it needed.** A helper account and a jail cgroup anchor.
  PermutationResearch/hearth#29 made both part of the documented install
  ([real-stack-host.md](../operations/real-stack-host.md)).
- **What it does not establish.** Qualification on physical hardware or on
  NixOS. The preflight says so itself: nested-virtualization evidence
  cannot qualify a physical host.

### Why a customer cannot be a container

A sandboxed Debian 13 container with 8 cores and 15 GB was evaluated the same
day and cannot run Hearth's machines:

- **KVM.** `/dev/kvm` was present but root-only. The host side of Hearth
  needs root anyway: TAP devices, nftables, cgroups, ZFS and the jailer.
- **ZFS** is a kernel module. A container shares its host's kernel, so only
  the host's owner can provide it.
- **systemd.** The filesystem appliance runs as a systemd 257+ unit with
  `PrivatePIDs=yes`. A container has no systemd of its own.
- **Reboot recovery** needs a new kernel boot ID (`filesystem reconcile`
  refuses without one). Restarting a container does not reboot a kernel.

That container is still useful for builds, tests (`cargo test -p
hearth-host` uses the fake host layer) and research.

### Proposal: three offerings, one stack

All three run the same Hearth. They differ in who owns the KVM hosts and
whether customers share one.

| Offering | Who owns the hosts | What a customer gets | Isolation between customers |
|---|---|---|---|
| **Self-hosted** | The customer: a server they buy | All of Hearth: control plane and host, possibly on one box | Not applicable: one customer |
| **Dedicated hosted** | We do: one host per customer, bare metal or a nested-virtualization VM such as 8 vCPUs / 16 GB | A Hearth of their own, run by us | A whole host per customer |
| **Shared hosted** | We do: a fleet of KVM hosts | A team with a quota, for example 8 vCPUs and 15 GB across its machines | Firecracker microVMs from several customers on one host |

**The hosted unit is a quota, not a container.** The "8 cores, 15 GB" in the
proposal becomes a team's quota. The pieces already exist:

- **Placement and quotas**
  ([placement-and-quotas.md](../operations/placement-and-quotas.md)):
  placement checks host capacity and the team's quota, both in one
  transaction.
- **Billing** ([billing.md](../operations/billing.md)): a monthly statement
  per team, from per-minute samples of each machine's vCPUs, memory and disk.
- **Control plane** ([high-availability.md](../operations/high-availability.md)):
  several instances can share one PostgreSQL. It has no KVM requirement, so
  it can run in containers.

The machines' isolation comes from the microVM:

- its own kernel;
- the jailer: a chroot, a dedicated UID and a cgroup per machine;
- a TAP device with its own nftables table, per machine.

**A host's sellable capacity is below its hardware.** Each jailed VMM gets
`HEARTH_JAIL_MEMORY_OVERHEAD_MIB` of headroom (default 256 MiB). The
filesystem appliance runs with `MemoryMax=1G` during image imports, growth
and account writes.

### Proposed order

1. **Self-hosted and dedicated hosted first.** Both are single-tenant, so no
   host ever carries two customers' machines.
2. **Shared hosted later, once three things are true:**
   - physical-hardware qualification has passed;
   - a security review of cross-customer isolation on one host is done (the
     smoke checks isolation only between clones of one person's machines);
   - the hosts are bare metal or a provider whose nested virtualization we
     have measured.

### What each offering is missing

- **Self-hosted:**
  - qualification on physical hardware;
  - NixOS appliance provisioning (`deploy/nixos` does not set up the
    filesystem appliance yet; [nixos.md](../operations/nixos.md));
  - an installer or image, because installing ZFS, the appliance and the
    jailer by hand is a high bar for a customer.
- **Dedicated hosted:**
  - a provider with nested virtualization or bare metal;
  - provisioning from the runbook;
  - backups and upgrades run per customer
    ([backup-and-restore.md](../operations/backup-and-restore.md)).
- **Shared hosted:** all of the above, plus:
  - the isolation review;
  - signup and payment. Billing produces statements only: it sends no
    invoices and takes no payments.

### Open decisions for the owner

1. **Whether to offer hosting at all.** [BRIEFING.md](../BRIEFING.md) sets
   "OSS only, self-hosted, sovereign, with no managed cloud on the critical
   path". A hosted offering is a deliberate change to that constraint.
2. **How to describe the license.** Hearth is MIT with the OpenAI/Anthropic
   rider (`LICENSE`, since `d39d008`): source-available, not OSI open
   source. The briefing still says "open-source" and "No license yet".
3. **Which offerings come first:** the proposed order above, or another.
4. **Host type for hosted offerings:** bare metal, nested-virtualization
   VMs, or both. Nested VMs passed the gate but cannot be qualified as
   physical hardware.

## 2026-11-26 — Decided: hosted first, one nested-virtualization VM per customer

**Status: decided by the owner on 2026-11-26, one question at a time, in a
review of the [product path](../plans/2026-11-23-product-path.md). Nothing
below is built.**

This settles open decisions 1, 3 and 4 of the 2026-11-23 proposal.
Decision 2, how to describe the license, is not settled here.

### Decisions

| ID | Decision | Notes |
|---|---|---|
| H-1 | **Hosted is the product.** Self-hosted waits until hosting runs well, and the repository stays private until then. | This changes `BRIEFING.md`'s "no managed cloud on the critical path". The self-hosted installer is the same one hosting uses, so it gets hardened on our own installs first. |
| H-2 | **Customers:** teams, solo developers and sovereignty buyers. | |
| H-3 | **Dedicated first.** One VM per customer, so no host carries two customers' machines. | Shared hosting comes later, under the three conditions in the 2026-11-23 entry. |
| H-4 | **Host type: nested-virtualization cloud VMs,** not bare metal. | Bare metal leaves the launch path. |
| H-5 | **Provider: the cheapest that passes the per-provider gate (H-6).** Regions: **North America and Europe.** | Each region's VM type needs its own gate run. |
| H-6 | **A provider and VM type are qualified** when the preflight, the slice-1 smoke (29 of 29) and both C02 steps (a killed filesystem helper, a controlled reboot) pass on that type, and the log is committed. | Claims name the provider and VM type, never "physical hardware". Today `--qualify` fails every virtualized host: `scripts/gate-host-preflight.sh` warns under any `systemd-detect-virt` result, and qualify turns every warning into a failure. Qualify must accept a nested VM type that has committed evidence. |
| H-7 | **One size: 8 vCPU / 16 GB.** | Estimate, not measured: 2 to 3 machines of 4 GB, after the OS, control plane, PostgreSQL, the appliance's `MemoryMax=1G` and 256 MiB of jail overhead per VMM. More sizes come after the beta, from measured use. |
| H-8 | **A complete Hearth per customer VM:** control plane, PostgreSQL and host. **We keep root** on the VM. **The customer's admin holds the console operator role:** egress approvals, teams and limits. | Installs, upgrades, backups and reboots stay automated because the customer cannot change the VM underneath them. |
| H-9 | **Sign-in: Auth0 by default.** An instance can use the customer's own OIDC issuer instead. | The owner's answer: "auth0 has that or recommended". Ordering and paying need a central account anyway. The control plane already accepts any HTTPS issuer (`crates/hearth-control/src/config.rs`). Auth0's prices are not checked. An Auth0 outage blocks new sign-ins on every instance. |
| H-10 | **Model keys: the customer's own,** entered in their instance. | C07's production ingress is not needed for launch. The per-team and per-person monthly limits still apply. |
| H-11 | **Price: a flat monthly Stripe subscription per size.** | Our cost is fixed per VM. Per-minute metering stays, to show usage. The amount is not set. |
| H-12 | **Provisioning is fully automatic:** a Stripe event, the provider's API, the install, the qualify gate, the hand-over. | If the gate fails, delete the VM and try one fresh VM. If that fails too: delete it, refund, email the customer, alert the owner, and keep the gate log as a finding. |
| H-13 | **Backups leave the VM, encrypted with a key we hold outside it.** A weekly full backup plus nightly incrementals, so at most a day is lost. | We can restore a customer onto a fresh VM without them. Incrementals are not built: `scripts/hearth-backup.sh` writes full streams only. |
| H-14 | **Upgrades are automatic:** our own instance first, then customers in batches, with a backup before each and an automatic rollback on a failed health check. | Needs the populated upgrade drill (C16) first, under [upgrade-and-rollback](../operations/upgrade-and-rollback.md). |
| H-15 | **Reboots happen in a weekly window the customer picks.** An urgent security fix may go outside it, with notice. | Without memory snapshots or live migration, a reboot stops every machine on the VM. Thread recovery after a reboot is reported, not yet run on a real host. |
| H-16 | **Support:** monitoring alerts the owner; email, next business day; no response-time promise at launch. | |
| H-17 | **Cancellation and failed payment:** on cancellation, or 7 days after a failed payment with reminders, take a final backup and delete the VM. Keep that backup 30 days for a restore or an export, then delete it. | |
| H-18 | **Egress is on for a new instance,** with a starter list we maintain: GitHub and the main package registries (npm, crates.io, PyPI and the like). | Other names go through the console's egress approvals (`web/console/src/pages/EgressApprovals.tsx`). |
| H-19 | **Private repositories come through a GitHub App broker,** the minimal slice of C12. The control plane mints a short-lived token for each clone or push; no token is stored in the guest. | The owner asked "what would Grok bot do?". The recorded answer follows the hosted coding agents whose method is known: Codex cloud, Cursor's background agents, Devin and Jules all use a GitHub App. The owner can still change it. |
| H-20 | **The customer picks the guest image per machine:** Ubuntu 24.04 (our own image, with the toolchain) or NixOS. | Neither is ready on x86_64. The Ubuntu rootfs used so far is Firecracker's CI artifact, and the NixOS guest has been built and booted on aarch64 only. |
| H-21 | **Beta: free, 5 customers, 2 months.** Customers enter through the real Stripe checkout with a 100% coupon. | The same event provisions their VM, and billing starts by itself when the coupon ends. |

### What this changes

- The 2026-11-23 proposed order (self-hosted and dedicated hosted first)
  becomes dedicated hosted first and self-hosted later.
- The product path's Phase 0 on bare metal becomes a gate run per provider
  and VM type (H-6).
- Not needed for launch: C07's production ingress (H-10) and a closed beta
  of self-hosters.
- Three answers widen the work before the beta: fully automatic provisioning
  (H-12), two regions (H-5) and two guest images (H-20). Each provider
  location needs its own gate run, and both images need building and booting
  on x86_64.

### Not decided

- The product name, and the domain for instance addresses.
- Which provider passes the gate.
- The price amount.
- How to describe the license (2026-11-23 decision 2).
