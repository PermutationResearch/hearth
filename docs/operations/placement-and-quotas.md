# Placement and quotas

Every new machine is placed on a host by the control plane, and counted against
its team's quota. Both decisions happen in the transaction that records the
machine, under locks on the team and the candidate hosts, so concurrent
requests can never together exceed a host's capacity or a team's quota.

## Host capacity

```bash
hearth-control host check h1                       # also records what h1 reports
hearth-control host capacity                       # every host: capacity and allocation
hearth-control host capacity h1 --mem-mib 60000    # set by hand; reports no longer change it
hearth-control host cordon h1                      # no new machines; running ones stay
hearth-control host uncordon h1
```

- **Reported capacity.** `host check` asks the host (`{"op":"info"}`) for
  its CPUs, memory and pool size. The control plane keeps
  `host_reserved_mem_mib` (default 1024) for the host itself.
- **Unknown capacity.** A host with no recorded capacity is placed on
  without limit, as before. Hosts with known capacity are preferred.
- **Counting.** Placement counts what the machine records ask for (vCPUs,
  memory, disk), not live usage. A machine created without a disk size
  counts `assumed_disk_gib` until its host reports the real size.

```toml
[placement]
strategy = "spread"          # or "pack"
vcpu_overcommit = 4.0        # CPUs are time-shared
mem_overcommit = 1.0         # guest memory is not overcommitted
disk_overcommit = 1.0        # zvols are sparse; raise only with monitoring
assumed_disk_gib = 16
host_reserved_mem_mib = 1024
```

- **Strategies.**
  - `spread` picks the host with the most memory left, which limits what
    one host failure takes down.
  - `pack` picks the fullest host that still fits, which keeps other hosts
    free for large machines or powering down.
  - Ties go to the host with fewer machines, then by name.
- **Regions.** A create request may name a `region`; only hosts there are
  considered.
- **Images.** `host check` records the images a host lists; a machine goes
  only to hosts that listed its image, or that never listed theirs.
- **Clones.** A clone always lands on its source's host (it is a ZFS
  clone). It is refused if that host is cordoned or full.
- **Refusals.** When nothing fits, the request fails with `409` and says
  why, e.g. `no host has room for 2 vCPUs, 4096 MiB, 10 GiB (h1 lacks
  memory; h2 lacks vCPUs)`. The host is never asked and nothing is
  recorded.

## Team quotas

```bash
hearth-control team quota acme                                   # show quota and usage
hearth-control team quota acme --machines 10 --vcpus 32 --mem-mib 65536
hearth-control team quota acme --vcpus none                      # remove one limit
```

- **What is capped.** Machine count, vCPUs, memory and disk; an absent
  limit is no limit.
- **Where it applies.** Creates, clones and resizes that grow are checked.
  A resize that only shrinks is always allowed, even above a quota that
  was lowered later.
- **Refusals** are `409`, e.g. `team acme quota is 32 vCPUs; 30 in use,
  this needs 4`.
- **API.**
  - `GET /api/v1/teams/{team}/quota`: members and instance admins.
  - `PUT /api/v1/teams/{team}/quota`: instance admins; the body is the
    whole quota, and every limit left out is removed.
  - `GET /api/v1/hosts/capacity`: instance admins.
  - `GET /api/v1/hosts`: instance admins; what the console's Hosts page
    shows. Each host's capacity and what it has given out, its running
    machines' CPU (with one point per usage report) and memory, its pool's
    free space with `pool_stale` past 30 minutes, and its build.

  Every change is audited as `instance.capacity`.

## What is not built

- Live usage (CPU and memory pressure) is not considered. Placement uses
  allocations only.
- No machine is moved between hosts. Moving needs `zfs send` with a route
  handover (DESIGN.md: "move").
- Image lists are as fresh as the last `host check`. An image imported on
  a host after that is not placed there until the next check. A host that
  never listed its images may receive any image, and refuses one it lacks.
- Image lists hold a host's public images only: those an operator imported.
  A team's template (an image the host materialized from an artifact) is
  placed only on the hosts where it is ready, which its receipts record
  (`template_hosts`); a host check does not change them.
