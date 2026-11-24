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
