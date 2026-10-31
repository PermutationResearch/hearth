# Host cards and the compact thread header, 2026-10-31

Two console changes on `feat/machine-cards`.

## Host cards

The Hosts page (Manage, instance admins only) shows a card per host:

- the CPU its running machines use together, as a share of its vCPUs, with
  a sparkline;
- the memory they hold against the host's memory;
- the pool's free space from the host's last report. A figure older than
  `machine_status` trusts (30 minutes) gets no bar and says its age;
- what the host has given out against its capacity, whether it accepts new
  machines, and its build against the control plane's.

The data comes from `GET /api/v1/hosts` (instance admins), added for this
page. Each usage report now appends one host-level CPU point
(`hosts.cpu_recent`, migration 77). Machines' own histories carry no time
and are cleared when a machine stops, so they cannot be summed into a host
line afterwards. A report where a running machine has no rate adds no
point.

## Thread header

Before, the header was three stacked rows: title and meta, then a
full-width control strip (Interface, Wallet, Appearance, session menu, Stop
session), then a "Fleet work" button on its own row. Now:

- **One row.** Title and state on the left. Find, Changes, Wallet,
  Appearance, the session menu, and Stop (only while there is something to
  stop) on the right. "N approvals pending" appears there when true.
- **One meta line.** Machine, directory, tokens (shortened, such as
  "9.6k"), context, and "reconnecting…" when true. The provider is not
  repeated there: it cannot change after a thread starts.
- **Once-per-session choices sit behind menus.** Appearance holds the
  Interface choice, Customize and Restore layout, and the browser-only
  storage notice. The session menu holds provider, workspace, connection,
  tokens and budget, and Show fleet work.
- **Phones.** Title and actions share the first line and the meta line runs
  under both. Stop is an icon; its accessible name stays "Stop session".

The accessible names other tests and the UI fixture use are unchanged
(`Hearth session controls`, `Wallet`, `Appearance`, `Session details`,
`Stop session`, `Interface`). Tests that pick an interface open Appearance
first.

## Evidence

All on hearthtest (Ubuntu 26.04) with this branch.

- `cargo test -p hearth-control --test host_overview --test machine_usage`:
  5 and 9 passed.
- `cargo clippy -p hearth-control --all-targets -- -D warnings`: clean
  ([checks.log](checks.log)).
- Console: typecheck clean. vitest passed 60 files and 505 tests
  ([checks.log](checks.log)). In a later run, `tests/machine-detail.test.tsx`
  failed once while another session's cargo build loaded the VM, then
  passed 3 of 3 runs alone. `vite build` succeeded.
- Red proofs. Each passes with its guard in place and fails with its defect
  applied:
  - `host-overview-is-for-instance-admins`
  - `host-cpu-point-needs-every-rate`
  - `host-pool-figure-goes-stale`
  - `console-host-card-no-bar-from-stale-pool`
- Screenshots. [`shots.mjs`](shots.mjs) drove a built console under
  `vite preview`, with mocked API data and the staged headless Chromium. The
  header measured 53 px tall on desktop (80 px before the actions stopped
  wrapping) and 85 px on a 390 px phone. The Hosts page had no sideways
  overflow and no page errors at either width, in dark and light.
  - [thread, desktop, dark](thread-desktop-dark.png)
  - [thread, phone, light](thread-phone-light.png)
  - [session menu, phone](thread-phone-light-menu.png)
  - [hosts, desktop, dark](hosts-desktop-dark.png)
  - [hosts, phone, light](hosts-phone-light.png)

## Not covered

- Neither change has run against a live control plane; the screenshots use
  mocked data.
- The full `hearth-control` test suite was not run, because of Mac disk
  space.
