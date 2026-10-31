# Live machine usage and build skew

**Status:** built, 2026-10-21. Evidence:
[live-usage-2026-10-21](../verification/live-usage-2026-10-21/README.md).

**Why.** The console's Machines page says "Resources show configured capacity,
not live usage": every card shows what a machine was given (vCPUs, memory,
disk), never what it is using. Nothing shows whether a host runs the same
build as the control plane. The Sidefleet comparison (2026-10-21) showed both
on one page; this plan takes the useful part and keeps Hearth's own limits.

## What is measured, and what it means

The host measures each machine from outside the guest. Nothing is asked of
the guest, so no guest software can make a machine look idle.

| Shown | Measured on the host | Honest caption |
|---|---|---|
| CPU, % of the machine's vCPUs | The VMM process's CPU time (`utime + stime` in `/proc/<pid>/stat`), as a difference between two samples, divided by the elapsed time and the vCPUs | Includes Firecracker's own overhead |
| Memory | The VMM process's resident memory (`VmRSS`), against `mem_mib` | Memory the machine holds on the host: guest pages once touched stay held (no balloon), so it does not fall when the guest frees memory |
| Disk | `used` of the machine's ZFS volume (`zfs get -H -p used`), against `disk_gib` | Blocks written to the volume: deleted files still count until the guest discards them |

A stopped machine shows its allocation only. A machine whose latest sample is
older than three intervals shows "no recent sample", never a stale number.

## The host: one new operation

`{"op":"usage"}` on `hearth-host rpc` (`rpc.rs`, `host/usage.rs`):

```json
{"build": "a1b2c3d4e5f6", "sampled_at_ms": 1790000000000,
 "machines": [{"name": "m-0123456789ab", "running": true,
               "cpu_ns": 81234000000, "started": "123456",
               "rss_bytes": 912261120, "disk_used_bytes": 4294967296}]}
```

- **Counters, not rates.** `cpu_ns` is cumulative. The control plane computes
  rates, so the host keeps no state between calls. `started` is the process's
  start time (field 22 of `/proc/<pid>/stat`), so a restarted VMM is never
  mistaken for a fall in CPU time.
- **One call per host per sample,** covering all of its machines. One
  `zfs get -r` over `<pool>/machines` lists every volume's `used`; a host
  without machines runs none.
- **Tests without a host.** `/proc` is read through a new `Sys` method
  (`process_usage(pid)`), so `FakeSys` tests can drive it.
- **Which process.** The pid is the one the host finds holding the
  machine's API socket, read only while that process still carries the
  machine's marker. A process that cannot be read gives no figures, never
  zeros.
- **Jailed machines are not checked yet.** The pid comes from the host's own
  view, so it should be the VMM's host pid under the jailer too; no jailed
  host has confirmed it.

## The control plane: a sampler

- **A loop in `serve`,** beside the billing meter, every
  `usage_sample_secs` (default 15, at least 5).
- **Which hosts are due.** A host with a running machine is due once its
  last sample is older than 0.8 of the interval. Any host with machines is
  due every ten minutes, since a stopped machine's written space changes
  only slowly.
- **One sampler per host across instances.** A host is claimed by an
  `UPDATE` of `hosts.usage_sampled_at` that matches only while the host is
  due. The first instance's update wins; the others find it no longer due.
  Instances share the work instead of multiplying SSH calls.
- **Storage** (migration 40, after redaction's 39):
  - **`machine_usage`:** one row per machine, updated in place. It holds the
    latest counters, `cpu_permille` (from the previous sample, NULL after a
    restart or on a first sample), `rss_bytes`, `disk_used_bytes` and
    `sampled_at`, plus `cpu_recent int[]`: the last 40 CPU readings, for the
    sparkline. It is a cache: nothing is billed or audited from it.
  - **`hosts`:** gains `build` and `usage_sampled_at`.
- **Failure.** A failed call leaves the rows as they are, and their age turns
  them into "no recent sample". Each failed sample is logged, so at most once
  per host and interval.

## Build identity and skew

- **Before this there was none.** `control_plane_instances.version` is
  `CARGO_PKG_VERSION`, which is `0.1.0` on every build.
- **A real one.** Each binary takes `option_env!("HEARTH_BUILD")` at compile
  time (`hearth_control::BUILD`, `hearth_host::BUILD`):
  - `scripts/lima-dev.sh` sets it from `git rev-parse --short=12 HEAD`, plus
    `-dirty` for a changed tree;
  - other builds should set it too; the Nix configuration does not build
    these binaries yet;
  - absent, it is `unknown`.
- **Reporting.** A host reports its own in `usage`, and the control plane
  keeps it in `hosts.build`. `info` and `control_plane_instances.version` are
  unchanged.
- **Skew per machine:** `same`, `different` or `unknown`, comparing its
  host's build with the serving instance's. Either `unknown` or a label
  ending in `-dirty` yields `unknown`: equal dirty labels do not identify
  equal uncommitted contents. Clean identifying labels retain same/different
  comparison. The readiness repair and actual-function red/green smoke are
  recorded in [repair evidence](../verification/repair-2026-10-23/README.md#readiness-continuation--selected-repairreadiness-scope).
  There is no "older" or "newer":
  revisions have no order without the repository.
- **Who sees what.** A team member sees only the status, for the machines
  the machine list already shows them, never a host's build or name. Showing
  instance admins both builds belongs to the capacity view (below).

## The console

- **Machine cards** (`MachinesList.tsx`) and the machine page
  (`MachineResources.tsx`) gain a usage block:
  - CPU % with a sparkline of `cpu_recent`, an inline SVG with no chart
    library;
  - memory held against allocation;
  - disk written against provisioned size.
  
  Each has the caption above. The dataviz rules apply: one series colour,
  no gradient text, and a figure for a screen reader as well as the line.
  Without a fresh sample, a tile shows the allocation.
- **The summary line** says the usage is measured on each host, and, for
  example, "1 on a host running another Hearth build". Without the usage
  route (an older control plane), it keeps "not live usage".
- **The machine page** says when the figures were measured, or that there is
  no recent sample, and gains a "Host build" fact.
- **Polling.** `useMachineUsage` refetches every 15 seconds, the default
  interval. `useMachines` is unchanged.
- **Host cards** (added 2026-10-31, `HostCard.tsx` on the Hosts page, for
  instance admins; `GET /api/v1/hosts`). The same parts as a machine card,
  for each host:
  - its machines' CPU together, as a share of its vCPUs, with a sparkline;
  - the memory they hold against the host's;
  - the pool's free space from its last report, with no bar once the
    figure is older than `machine_status` trusts (30 minutes);
  - what it has given out against its capacity, its cordon state, and its
    build.

  The sparkline's points are kept per host at each report
  (`hosts.cpu_recent`, migration 77), because machines' own histories carry
  no time and are cleared when a machine stops. A report where a running
  machine has no rate adds no point.

## Tests and red proofs

- **Host:**
  - the `usage` operation with `FakeSys`: a running machine's counters, a
    stopped machine's disk only;
  - parsing `zfs get -Hp` output;
  - unknown fields refused.
- **Control plane:**
  - a rate from two samples;
  - a restart gives NULL, not a negative rate;
  - `cpu_recent` holds at most 40;
  - two instances sample a host once per interval;
  - skew as `same`, `different` and `unknown`;
  - a stale sample shows no figures;
  - the API's usage follows the machine list's existing authorization.
- **Console:**
  - vitest for a running, a stopped and a stale machine, a first sample,
    the sparkline's hover, the list's build count, and a control plane
    without the route;
  - the tiles in a real browser at 1280 px light and 375 px dark, since
    jsdom does not load the stylesheet.
- **Red proofs:**
  - a rate without the previous sample;
  - an unbounded history;
  - a second instance sampling the same host;
  - `unknown` counted as `same`;
  - a stale sample shown.

## Not in this plan

- **Usage per host** (the host's own CPU and pool): instance admins'
  capacity view.
- **Updating hosts from the console.** Sidefleet's "Update to latest" runs an
  unsigned `curl | sh`. Hearth's hosts change through their NixOS
  configuration.
- **Usage history beyond the last 40 samples, and alerts.** Monitoring is
  `docs/operations/monitoring.md`'s job.
