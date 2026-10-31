# Tools only a machine owner can offer: status, trial clones, port previews

Status: approved, 2026-10-28, from `slice-2/control-plane` `f9a6a4c`.
The owner accepted all seven recommended choices below without changes.
Slice 1 (`machine_status`) built 2026-10-30 on `feat/machine-aware-tools`
([as built](#slice-1-as-built-2026-10-30)); slice 2 (`try_in_clone`) built
the same day ([as built](#slice-2-as-built-2026-10-30)); slice 3
(`expose_port`) built 2026-10-31 on `feat/expose-port`, domain mode only
([as built](#slice-3-as-built-2026-10-31)).

## Why

A thread's tools today (`tools::builtin`, `tools/fleet.rs`,
`tools/spec_catalog.rs`) cover what a general coding agent has: files, a
shell, the language server, a debugger, subagents, tasks. They don't use
what only Hearth knows or owns about the machine the agent works on.

- **The agent can't see that the disk is filling.** It finds out when a build
  fails with `No space left on device`, or worse, when the guest gets `EIO`.
  The control plane already samples each machine's volume and knows the
  team's quota, but no tool shows them.
- **Trying something risky means doing it on the real machine.** Checkpoints
  and undoable restore (`undoable-restore.md`) let a person roll the machine
  back afterwards, but a restore stops the machine and every thread on it.
  The agent has no way to try something on a copy and keep only what it
  learned.
- **A dev server on the machine reaches no one.** People in the thread can't
  open what the agent just started. They need their own SSH tunnel.

Three tools, in three slices that don't depend on each other:
`machine_status`, `try_in_clone` and `expose_port`.

## What the code allows today

These facts shape the design. Each was read from source on `f9a6a4c`.

- **Usage.** `machine_usage.disk_used_bytes` is the ZFS volume's `used`
  (`docs/plans/live-machine-usage.md`), not the guest filesystem's free
  space. Deleted files count until the guest discards them, so it can't
  answer "how much room do I have". Only `df` in the guest can.
- **Host pool.** `host/capacity.rs` reads the pool's `used,available`, but
  only at `host check`, and stores the total (`hosts.disk_gib_total`), not
  what is free.
- **Quotas.** `team_quotas` caps machines, vCPUs, memory and disk per team
  (migration 28), checked under lock when a machine is created, cloned or
  resized.
- **Clones need a stopped source.** `Host::clone_machine`
  (`hearth-host/src/host.rs`) refuses a running source ("stop it before
  cloning so its disk is consistent") and snapshots the live disk itself.
- **Checkpoints don't.** `Host::checkpoint` snapshots a running machine with
  `Consistency::Crash` ("what a power cut would leave"). Restore already
  clones a checkpoint snapshot (`host/checkpoint.rs`).
- **A dataset with a clone can't be destroyed plainly.** The undoable-restore
  evidence shows `destroy -r` of a machine is refused with "volume has
  dependent clones".
- **Guests have no forwarded traffic.** The per-TAP nftables table
  (`host/network.rs`) drops every forwarded packet to and from the guest, and
  accepts only the host's own SSH and its replies. The host can open a TCP
  connection to any guest port. Nothing in the guest can reach out except
  through paths the control plane provides.
- **SSH.** The control plane runs OpenSSH's `ssh` (`sshexec.rs`) as the
  person, with a Hearth certificate. Neither `images/nixos/guest.nix` nor
  `SSHD_DROPIN` sets `AllowTcpForwarding` or `DisableForwarding`, so
  OpenSSH's default (forwarding allowed) should apply. This hasn't been
  checked on a running guest.
- **The session cookie** is `Path=/; HttpOnly; SameSite=Lax` with no `Domain`
  (`http.rs:813`), so it is host-only. Browsers send it to every port of that
  host, because cookies ignore ports.

## 1. `machine_status`

**What the agent gets.** One call with no arguments returns:

- the guest filesystems holding the working directory and `/`: size, used,
  free, and free inodes (`df -Pk`, `df -Pi`);
- memory available (`MemAvailable` from `/proc/meminfo`), CPU count, and the
  1-minute load;
- the machine's size (`vcpus`, `mem_mib`, `disk_gib`) and the volume's
  `used` from the latest `machine_usage` sample, with how old that sample is;
- the team's quota headroom: each `team_quotas` limit minus what the team's
  machines hold, or "no limit";
- the host pool as a level, `ok`, `low` or `critical`, never in bytes;
- one line saying what is low, if anything (for example, "guest / has 1.2 GiB
  free: below 2 GiB").

**Spec.** `Class::Inside`, `changes: false`, `machine: true`,
`Replay::Safe`. The guest part is a fixed command the control plane owns.
The model can't change it, and it runs pinned like a read-only `bash`
(`run_pinned_bash`).

**Host pool level.** The host already runs `zfs list` for each usage sample
(`host/usage.rs`). Add the pool's `available` to that reply and store it on
the host row (migration 72, `hosts.pool_available_bytes`; check the next
free version before taking it). The level comes from that number and
`disk_gib_total`.

**Choice 1. Show the host pool in bytes or as a level?** Decided (owner, 2026-10-28): a
level. A host is shared between teams, and bytes would tell one team how
much the others use.

**Choice 2. Thresholds.** Decided (owner, 2026-10-28): in `ToolSetup` (operator-owned), with
defaults of guest free below 2 GiB or 10 %, inodes below 5 %, and host pool
below 10 % (`low`) or 3 % (`critical`).

**Choice 3. Nudge without being asked?** Decided (owner, 2026-10-28): yes, cheaply. When a
`bash` result contains `No space left on device`, `Disk quota exceeded` or
`Input/output error`, the control plane appends the `machine_status` text to
that result and records a `Friction`. It doesn't run `df` on every call.

**Limit, said in the tool's description.** The host pool level doesn't see a
full disk underneath the host. A host that is itself a VM on a laptop whose
disk is full gives guest `EIO` while its pool still looks fine.

### Slice 1 as built (2026-10-30)

Evidence: [machine-status-2026-10-30](../verification/machine-status-2026-10-30/README.md).

- `tools/machine_status.rs`: the spec, the fixed probe (`df -Pk -- . /`,
  `df -Pi -- . /`, `MemAvailable`, `nproc`, `loadavg`), its parser, the
  `Thresholds` (`[tools.machine_status]`, validated at config load) and the
  text. A call with any argument is refused before the guest is reached.
- `threads/status.rs`: runs the probe over the thread's session, pinned, with
  a 30 s limit, and joins Hearth's records: machine size, the latest
  `machine_usage` sample and its age, the team's quota left
  (`placement::team_holdings`, the unlocked read `lock_team` now uses, with
  `[placement] assumed_disk_gib`), and the host pool level. The nudge runs the
  same status after a `bash` result, on both the reached-machine and fleet
  paths.
- **Migration 75** (`0075_host_pool_available.sql`) adds
  `hosts.pool_available_bytes` and `pool_sampled_at`. The host's usage report
  gains `pool_available_bytes`; a report without it keeps the last figure and
  its time. A figure older than 30 minutes, or a host without
  `disk_gib_total`, shows `unknown`.
- `Replay::Safe` was added to the reviewed list in `tests/tool_replay.rs`. The
  configuration digest changed; `docs/verification/evals/` records an
  exemption for the new tool schema.
- On a fleet worker, the guest figures are the worker's and the rest are the
  thread's machine's.

## 2. `try_in_clone`

**What the agent gets.** `try_in_clone { command, timeout_secs? }` runs
`command` in a throwaway copy of this machine, as the person, in the same
working directory. It returns the exit status, the output (cut like `bash`,
30,000 characters), and what the command changed in the working directory:
`git status --porcelain` and `git diff --stat` when it is a repository,
otherwise the files under the working directory with a newer mtime. The copy
is deleted before the call returns. Nothing it did reaches the real machine.

**How it runs.**

1. The host snapshots the running source as
   `<pool>/machines/<name>@try-<call id>`, with the consistency it records
   for checkpoints (`crash` while running). It isn't published as a
   checkpoint and must not appear in the `checkpoints` listing.
2. A new host op, `machine clone-snapshot`, clones that snapshot into a new
   machine (`zfs clone`, `personalize`, `save`), like `clone_machine` without
   its "source is stopped" rule, because it reads a snapshot and not the live
   disk. The clone gets its own address, host keys, machine-id and principal,
   as clones already do.
3. The control plane reserves the clone like `clone_machine` does
   (`place_and_reserve` with the source): it counts toward the team's quota
   and is billed by the minute like any machine. No room means the call fails
   with the quota's explanation.
4. Start, wait for SSH, run the command, collect.
5. Stop the clone, delete it, destroy the snapshot.

**Spec.** `Class::Inside`, `changes: true` (it creates a machine and costs
money, so `ask` mode waits for it), `machine: false` (the control plane
drives it), `Replay::Never`. `timeout_secs` defaults to 600, with a maximum
of 1800 (`MAX_TIMEOUT_SECS`).

**Why it is Inside.** The clone reaches no more than its source does: the
host drops all forwarded traffic for every TAP. If a later network profile
gives machines egress, that profile must apply to trial clones too, or this
tool becomes `Outside`. A test pins this (T6 below).

**Recovery.** The call records the clone's reserved host name and the
snapshot name in `tool.started`. A call cut short by a restart is uncertain,
as every `Replay::Never` call is. Reconciliation deletes that clone if it
exists, then the snapshot, using the existing `record_uncertain_machine`
path. A clone whose call was lost never stays running.

**Interactions.**

- **Deleting the source during a trial.** `destroy -r` would be refused
  ("dependent clones"). Deleting the machine first cancels its trials and
  waits for their clones to go, then deletes.
- **Restore during a trial.** Restore renames the machine's dataset to a kept
  disk, and the trial snapshot moves with it. Cleanup finds the snapshot by
  guid across the machine's family, as restore already does for checkpoints.
- **Retention.** A trial snapshot is never a checkpoint and never counts
  toward `keep`.
- **Credentials.** The clone holds a byte copy of the disk, including any
  credential files on it, for the life of the call. It is reached only by its
  own certificate principal, and it is deleted at the end.

**The description must say:** the copy is a power-cut copy (a file being
written at that moment may be torn, so a build directory may need cleaning);
it costs machine minutes; and it takes as long as booting a machine. That
boot time hasn't been measured, and slice 2 measures it first.

**Choice 4. One command or a subagent?** Decided (owner, 2026-10-28): one command first. A
subagent on the clone (`spawn_agent { clone: true }`) fits multi-step trials
better, but it ties the clone's life to a thread's life, which is a harder
cleanup. Add it after the one-command version has run on a real host.

**Choice 5. Show trial clones in the console's machine list?** Decided (owner, 2026-10-28):
yes, labelled "trial of `<machine>`", with a column on `machines`
(`trial_of_call`, a later migration) so people see what is costing them and
recovery can find orphans.

### Slice 2 as built (2026-10-30)

Evidence: [try-in-clone-2026-10-30](../verification/try-in-clone-2026-10-30/README.md).

- **Host.** `Host::trial_clone` and RPC op `trial_clone` (not a separate
  `machine clone-snapshot`): it takes the snapshot itself, as
  `<dataset>@clone-<target>` like any clone, so deleting the trial destroys
  it with no new cleanup path. A running source is snapshotted with
  `hearth:checkpoint-consistency=crash` after `blockdev --flushbufs` on its
  device (without the flush, a real-stack copy missed writes the guest had
  synced seconds before); a stopped one, `stopped`. `clone_machine` and
  `trial_clone` share `clone_from_snapshot`.
- **Control.** `service/trials.rs`: `start_trial` (reserved through
  `place_and_reserve` like a clone, named `trial-<8 hex>`), `end_trial`
  (refuses a machine that is not a trial), `trial_of_call`, and
  `remove_trials_of`, which `delete_machine` runs before deleting a source.
  **Migration 76** adds `machines.trial_of` (a foreign key, so a source with a
  trial cannot be deleted) and `trial_call` (`<thread>:<call>`, unique). The
  machine API carries `trial_of`.
- **Tool.** `tools/try_in_clone.rs` (spec, arguments, result text) and
  `threads/trial.rs`: copy, reach the copy through the usual reach path
  (`reach_machine` with the copy's name), run the command as the starter, read
  `git status --porcelain` and `git diff --stat` pinned (or list the files the
  command wrote), then delete the copy. The copy's files are not the call's
  `changes`. A copy that cannot be deleted makes the result uncertain.
- **Recovery.** An uncertain `try_in_clone` finds its copy by `trial_call` and
  deletes it; the result says so.
- **Console.** The fleet card says "trial copy of `<machine>`"; the machine
  page lists "Trial copy of".
- Interactions not built: restore during a trial (the plan's guid lookup);
  the trial snapshot moves with a restored dataset, and deleting the trial
  then destroys `<old dataset>@clone-<trial>` by name, which a restore has
  renamed. Not tested.

## 3. `expose_port`

**What the agent gets.** `expose_port { port, minutes? }` returns a URL to
the server on that guest port, which people in this thread can open in their
browser. `minutes` defaults to 60, with a maximum of 480. The thread shows
the link. A person can revoke it from the console, and it expires on its own.

**Spec.** `Class::Inside` (only signed-in people who may view the machine
can open it), `changes: true`, `machine: false`, `Replay::Never`. A journal
event `port.exposed` records the port, the expiry and who started it, and
`port.revoked` records its end.

**How a request travels.** Browser → a preview listener in the control plane
→ `ssh -W 127.0.0.1:<port>` as the person who owns the thread, through the
same certificate path `sshexec` uses → the guest. One `ssh` per browser TCP
connection. Keep-alive keeps that to a handful per page, and slice 3
measures it. WebSocket upgrades pass through, because dev servers use them
for hot reload.

**The preview must have its own host name.** A dev server's pages run
scripts, so they can't share the console's origin. Renders can, because they
run none. A different port isn't enough: the console's cookie goes to every
port of the host, and a `SameSite=Lax` cookie treats every port of the host
as the same site. So:

- Previews are served only on `preview_domain`, a new operator setting
  (`<token>.preview.example.org`). With it unset, the tool isn't offered.
- Entering a preview: the console mints a one-time code and redirects to
  `https://<token>.<preview_domain>/__hearth/enter?code=…`. That sets a
  host-only `__Host-` cookie for that one preview and redirects to `/`.
- The proxy forwards no `Cookie` or `Authorization` the browser sent for
  Hearth, and strips its own preview cookie before the request reaches the
  guest.
- Each request checks that the preview hasn't expired or been revoked, and
  that the person can still view the machine. Removing someone from the team
  closes their previews at their next request.

**Choice 6. Previews on the tailnet instance.** MagicDNS has no wildcard
subdomains, so `<token>.preview` names aren't available there. Decided (owner, 2026-10-28):
wildcard DNS and TLS where the operator has a domain. On a tailnet, use one
extra preview host name for all previews, routed by path, and say plainly
that previews then share one origin with each other (not with the console).

**Choice 7. Public share links.** Decided (owner, 2026-10-28): not in this plan. Every
preview needs a signed-in person who may view the machine.

**First step: a spike.** Before building, confirm on a real guest that
`ssh -W` works for a person's certificate login under the managed login
dispatcher. If the guest's sshd refuses forwarding, the route changes to a
host-side connection (the host can reach any guest port), and the plan comes
back to the owner.

### Slice 3 as built (2026-10-31)

The spike ran first, on hearthtest (2026-10-31): `ssh -W 127.0.0.1:<port>` as
a person's certificate login works under the managed login dispatcher. The
guest's sshd keeps `AllowTcpForwarding` at its default, Hearth writes no
`ForceCommand`, and `/etc/hearth/login-shell` wraps only commands, so a
forwarding channel never passes through it. One first-run `ssh` hung for
about 40 minutes and did not reproduce; the proxy bounds every step with a
timeout.

- **Config.** `[preview] domain` (`config.rs`). Previews are served at
  `<token>.<domain>` with `public_url`'s scheme; plain HTTP is refused except
  under `localhost`, because the preview cookie is `Secure`. With no domain
  the tool is not offered.
- **Migration 78** (`0078_machine_previews.sql`): `machine_previews` (token,
  port, starter, expiry, revocation; one per call), `preview_entries`
  (one-time codes, hashed, a minute, bound to the console session that minted
  them) and `preview_sessions` (what the preview cookie stands for: one
  console session on one preview, so signing out of the console ends it).
- **Tool.** `tools/expose_port.rs` and `threads/previews.rs`: the preview
  and its `port.exposed` event commit together. At most 20 live previews per
  machine. Recovery of a lost call reports the preview it made, if any.
- **Serving** (`preview_proxy.rs`). A middleware ahead of every console route
  and check takes requests whose `Host` is a preview host. Without a usable
  cookie a page load goes to the console's `GET /preview/{token}`, which signs
  the person in if need be, checks `ViewMachine`, mints a code and sends the
  browser to `/__hearth/enter`, which sets `__Host-hearth-preview` and goes to
  the page asked for. Each request needs the preview live, the console session
  live and `ViewMachine` now. Forwarding: per upstream connection, a tunnel
  ticket as the starter (wakes the machine and keeps it up, as the terminal
  does), a key and five-minute certificate of its own (`preview=<id>` in its
  key id, recorded like every certificate), `ssh -W 127.0.0.1:<port>`
  (`terminal::forward`), and HTTP/1.1 over it. Idle connections are kept 60 s,
  at most 8 per preview and 256 in all. A WebSocket upgrade gets its own
  connection, relayed until either side closes or the person's access ends
  (checked every second). The guest gets `Host: localhost:<port>` and
  `X-Forwarded-Host`; Hearth's cookies, and an `Authorization` that is a
  Hearth session, are removed. The guest's `Set-Cookie` for the preview
  cookie is dropped.
- **Console.** `GET` and `DELETE /api/v1/teams/{team}/machines/{machine}/previews[/{id}]`.
  Revoking needs the starter or `machine.ssh`, and records `port.revoked` in
  the thread with the revocation. The thread shows the link
  (`port.exposed`) and that it ended; the machine page lists open previews
  with Revoke. Expiry is not journaled: `port.exposed` carries the expiry.
- **Not built.** The tailnet mode of choice 6 (one preview host name, routed
  by path); keep-alive opens per page (not measured); the real-host check (a
  browser loading a Vite dev server with hot reload through a preview).

## Order and verification

Three slices, each verified before it merges: `machine_status`, then
`try_in_clone`, then `expose_port`. Each has one regression test for each row
below, through public seams (`tests/common/agent.rs`, the fake host in
`hearth-host/src/sys/fake.rs`). Each test is proved red with its guard
removed, and added to `tests/mutations` so `regression-mutation-check.sh`
replays it.

| # | Behaviour | Test | Red when |
|---|---|---|---|
| T1 | `machine_status` runs without waiting in `ask` and its guest command can't be changed by the model | Thread in `ask` calls it with extra arguments; no approval, schema refuses arguments, the fixed command ran | `changes: true`, or arguments reach the command |
| T2 | Host pool shows as a level, never bytes | Fake host reports pool bytes; tool text contains `low` and no byte count | Bytes formatted into the text |
| T3 | ENOSPC in a `bash` result appends status and records friction | Fake `bash` output with `No space left on device` | Nudge removed |
| T4 | A trial leaves the source untouched and the clone gone | Fake host: run `try_in_clone` that writes a file; source has no file, no `try-` dataset or snapshot remains | Cleanup step removed |
| T5 | A trial cut short by a restart is reconciled, not re-run | Kill the control plane mid-trial; on restart the call is uncertain and the clone is deleted | Recovery skips the recorded clone |
| T6 | Trial clones get the same no-forwarding table as any machine | Host policy for the clone's TAP equals the source's profile | Clone created without `install_tap_filter` |
| T7 | Trial clones count toward quota | Team at `max_machines`; call fails with the quota explanation | Reservation bypassed |
| T8 | Deleting a machine with a running trial cancels the trial first | Start trial, delete source; trial cancelled, clone and snapshot gone, delete succeeds | Delete issued without cancelling |
| T9 | A preview never receives the console's cookie | Request to the preview with the console cookie; guest server sees no `Cookie` from Hearth | Header passed through |
| T10 | Previews are refused off `preview_domain` and after expiry or revocation | Same token on `public_url`, expired, revoked: all refused | Host check or expiry check removed |
| T11 | A removed team member loses their previews at once | Remove member; their next request is refused | Per-request permission check removed |

Each slice also runs on a real Linux host before it is called done, because
the fake host proves neither ZFS nor sshd behaviour: a real `zfs clone` of a
`crash` snapshot boots, the boot time is recorded, and a real browser loads a
Vite dev server through a preview with hot reload working.

## Not in this plan

Decided by the owner on 2026-10-28, while this plan was being drafted:

- **No generic MCP client registry.** The 2026-10-25 workbench plan's
  choice stands: external reach goes through `integration_run` or an
  equivalent named tool. A registry would be a second way for tools to
  appear, authenticate and run, and it would reopen the authority rules:
  Postgres decides, the guest never authorizes itself, and outside calls use
  scoped grants. Reopen it only for a concrete integration that a
  `ToolDefinition` plus `integration_run` or a short-lived grant can't
  express without losing authorization, uncertain-call handling or the
  per-person UID. Even then, every call still goes through the control
  plane's decision and the journal, with a red proof that removing the check
  lets an unauthorized call through.
- **Send schemas on request (next plan).** Use the existing
  `crates/agent/tools/src/tool_search.rs` so a turn starts with only the tools
  it always needs. The schemas a search finds are added for later calls.
  Authorization, budgets and replay classes stay where they are; only when
  the schema bytes enter the prompt changes. It is red when every schema goes
  out every turn, or when a schema the agent searched for is left out. It
  doesn't touch OptChat or history search.
- **`fetch` (after that).** Takes a URL and returns markdown plus a source
  record: URL, time, content hash. It is an outside call, `Replay::Never`,
  and journaled. On the current network profile a guest can't reach the web
  (forwarding is dropped, as above), so the fetch runs through a
  control-plane outside path under the person's identity, not in the guest.
  No search index, crawling or credentials in the guest. `curl` stays for
  raw access wherever a machine has egress.
- **Post-edit diagnostics (after `fetch`).** After `edit_file` or
  `write_file`, ask the file's language server, as `lsp_find` does, for
  diagnostics on just the touched files, within a time limit. A slow server
  gives no diagnostics instead of a blocked turn. Hover text only when the
  agent asks for it.
- **No persistent Python/Bun session yet.** Detached `bash` covers
  background jobs. Wait for a measured case it can't handle.

Also out:

- A browser or vision tool for the agent: its own plan.
- Restoring from a trial into the real machine. The agent applies what it
  learned with its normal tools.
