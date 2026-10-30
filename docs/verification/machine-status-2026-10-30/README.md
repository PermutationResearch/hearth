# `machine_status`, slice 1 of machine-aware tools — 2026-10-30

Branch `feat/machine-aware-tools`, from `slice-2/control-plane` `658810e`.
Plan: [machine-aware-tools.md](../../plans/machine-aware-tools.md), slice 1.
Host: `hearthtest` (Lima, Ubuntu 26.04, Linux 7.0.0-28 aarch64, nested KVM),
PostgreSQL 18.6, ZFS 2.4.1. Source copied into the VM from the worktree; debug
builds without debug info (`CARGO_PROFILE_DEV_DEBUG=0`, `-j2`).

## Tests

[`test-runs.log`](test-runs.log) has every `Running` and `test result` line.

| Suite | Result |
|---|---|
| `hearth-control --test machine_status` (new) | 9 passed |
| `hearth-control --test machine_usage` | 9 passed (one new) |
| `hearth-host --test usage` | 7 passed (one new) |
| `hearth-control --lib` | 86 passed |
| `thread_tools` 40, `approval_rules` 20, `migrations` 9, `eval_configuration` 1 | all passed |
| `configuration_reload` 6, `detached_calls` 7, `eval_tool_sets` 6, `fleet_tools` 8 | all passed |
| `integration_tools` 8, `note_proposals` 9, `provider_schedules` 5, `tool_definitions` 2 | all passed |
| `tool_replay` | failed once, as designed: its reviewed list of `Replay::Safe` tools lacked `machine_status`. Added (the plan declares it `Replay::Safe`); then 7 passed |

`cargo clippy -p hearth-control -p hearth-host --all-targets -- -D warnings`:
clean. Not run: the whole `hearth-control` test suite (the Mac's disk, which
holds the VM's sparse disk, had about 3 GiB free).

The plan's rows for this slice:

| # | Test |
|---|---|
| T1 | `in_ask_it_runs_unasked_and_the_model_cannot_change_its_command`: a thread in `ask` calls it with `{"command": "touch pwned"}` (refused, `failed`, no file made) and with `{}` (done, reads the working directory's filesystem); no `tool.pending` |
| T2 | `the_host_pool_shows_as_a_level_never_in_bytes` and `the_host_level_comes_from_the_hosts_last_report`: 73 GiB free of 1000 shows `host: low`, and no byte form of it appears. `Facts` carries only a `PoolLevel`, so bytes cannot reach the text |
| T3 | `a_full_disk_in_a_bash_result_appends_the_status_and_records_friction`: a `bash` result with `No space left on device` gets the status and a `disk_trouble` papercut; the next ordinary result gets nothing |

## Red proofs

[`red-proofs.sh`](red-proofs.sh), [log](red-proofs.log): each check passed on
the clean tree, then failed at its guarding assertion with its
`tests/mutations/<name>/defect.patch` applied.

| Mutation | Defect | Caught by |
|---|---|---|
| `machine-status-runs-unasked-in-ask` | `changes: true` | "it never waited" |
| `machine-status-refuses-arguments` | any object accepted | `s1` was `done`, not `failed` |
| `machine-status-old-pool-figure-is-unknown` | the age check removed | "an old figure is no figure" |
| `machine-status-disk-trouble-nudges-bash` | the nudge skips `bash` | `b1`'s result lacked the status |
| `usage-keeps-last-pool-figure` | `coalesce` removed | the second sample cleared the figure |
| `host-usage-reports-pool-free-space` | the figure parsed to `None` | `None` instead of 50 GiB |

## Real ZFS

[`pool-usage-trial.sh`](pool-usage-trial.sh), [log](pool-usage-trial.log): this
branch's `hearth-host` on a fresh 4 GiB file-backed pool. With no machines the
report has no pool figure (and asks ZFS nothing, as before). With one machine,
`pool_available_bytes` was 3703319040, the same as `zfs get -Hp available`.

## Not shown

- The guest command in a Firecracker guest. The thread tests ran it over SSH on
  hearthtest's own Ubuntu userspace (real `df`, `/proc/meminfo`), with the
  pinned `PATH`; a NixOS guest finds the same programs under
  `/run/current-system/sw/bin`, which the pinned `PATH` lists first.
- The control plane's sampler against a real host: covered here by the
  in-process host (`FakeRpc`) and the real `hearth-host` report separately.
- A fleet worker: its call runs the guest command on the worker, while the
  machine, quota and host figures are those of the thread's machine.
