# Hearth NixOS flake: Nix versus iets, 2026-10-18

**Result:** all six selected derivation paths matched. On ARM rootfs evaluation with client caches disabled, `iets` with four workers took **1.01 s versus Nix's 1.47 s**, using **949 MiB versus 604 MiB** peak resident memory (medians of three). Its tracing-cache hit took **less than 10 ms / 17 MiB** in a fresh process. The published binary also failed to start its evaluator under fcnest's original memory-overcommit policy; a temporary VM-only workaround was required and restored. **Hearth's existing build path is unchanged.**

Follow-up: the [stack investigation](../iets-stack-2026-10-18/README.md) demonstrated a diagnostic `MAP_NORESERVE` launcher that preserves the full stack and runs this release under the original policy 0. [numtide/iets#186](https://github.com/numtide/iets/issues/186) contains the root cause, proposed fix, complete launcher and reproduction commands. Hearth's build path remains unchanged.

## Inputs and method

- Nix **2.35.3**, the existing installation used by Hearth's VM. `iets` **0.1.0**, published 2026-10-11, commit `2172bd4220ae9e80c13ee0f06d71221761923eff`. The 9,009,832-byte aarch64 release asset matched GitHub's published SHA256 `9b66d848a98d3d08825896b7771cb67174e023263581d134adc26e4f22b1959d`. This tests the released binary, not current `main` or the README's Nix 2.34.8 baseline. [Release](https://github.com/numtide/iets/releases/tag/v0.1.0), [pinned source](https://github.com/numtide/iets/tree/2172bd4220ae9e80c13ee0f06d71221761923eff).
- Hearth's exact `images/nixos/{flake.nix,flake.lock,guest.nix}` copied into an isolated directory; nixpkgs locked to `26f4107e47e3ad0ffd0db220469ba83b6f6d96e8`. Saved hashes match both the measured files and the original repository files. Failure cases modified separate copies only.
- `fcnest`: aarch64 Linux, 4 vCPUs, 4 GiB assigned RAM, about 3.6 GiB disk free at start. No nested Firecracker guest, Rust/Nix build, new Nix profile, symlink override or global Nix configuration change.
- Same `/nix/store` and cached, locked inputs, offline evaluation, fallback disabled for iets. `strace -f -e execve` on an uncached native evaluation observed only the iets executable, with exit 0. No Nix fallback process was launched in that audited run.
- Fresh process for every sample. Three rotated repetitions per client for warm and uncached regimes; five additional rotated warm samples use a monotonic clock because GNU `time` rounds below 0.01 s. The follow-up records runner-observed wall time, including Python's timeout/completion polling and GNU time wrapper; its 7.5–7.9 ms values are an upper bound on command time, not an intrinsic evaluator latency. Report warm hits as **less than 10 ms**, without interpreting sub-millisecond differences. Peak RSS is GNU `/usr/bin/time` `%M`: each row's process high-water mark, reported below as the median of those peaks, not virtual address space.
- The same explicit query was used: `packages.aarch64-linux.rootfs.drvPath`. Nix used `eval --offline --no-write-lock-file --raw path:<copy>#<attribute>`; iets used `eval --workers 1|4 --raw <copy>#<attribute>` with `IETS_OFFLINE=1`, `IETS_NO_FALLBACK=1`, and isolated cache directories. Uncached adds Nix `--option eval-cache false` or iets `--no-cache`.
- Nix's configured `eval-cache` was true for warm runs. The selected Nix query still took roughly 1.5 s on repeat; this does not establish how other Nix subcommands benefit from its cache. Iets warm numbers are identical-query tracing-cache hits, not uncached evaluator speed or proof of cache invalidation after edits.
- **No OS page-cache flush.** “First isolated cache” means first use of that client's disposable cache, not a cold machine or cold filesystem. Inputs were resolved before measurement. Client startup, path resolution and local-store interactions are included in wall time. A 150-second / 2-GiB sampled process-tree RSS guard never fired.

## Evaluation time and resident memory

Main ARM rootfs query:

| Regime | Client | Wall median | Range | Median peak RSS |
|---|---|---:|---:|---:|
| Uncached, 3 runs | Nix 2.35.3 | 1.47 s | 1.44–1.47 s | 603.7 MiB |
| Uncached, 3 runs | iets, 1 worker | 1.37 s | 1.36–1.42 s | 685.8 MiB |
| Uncached, 3 runs | iets, 4 workers | 1.01 s | 0.99–1.07 s | 949.4 MiB |
| Warm, 5 follow-up runs | Nix 2.35.3 | 1.52 s | 1.47–1.68 s | 605.9 MiB |
| Warm, 5 follow-up runs | iets, 1 worker | <10 ms | runner observed 7.48–7.90 ms | 17.4 MiB |
| Warm, 5 follow-up runs | iets, 4 workers | <10 ms | runner observed 7.57–7.77 ms | 17.4 MiB |

Four-worker iets reduced uncached wall time by about **31%** (1.46× speedup) while increasing peak RSS by about **57%**. Single-worker iets was about **7% faster** and used about **14% more RSS**. These are small-sample measurements of this flake on this VM; four workers also consume more parallel CPU resources than the single-threaded Nix evaluator.

First isolated-cache runs, measured once each:

| Client | Wall | Peak RSS |
|---|---:|---:|
| Nix | 1.50 s | 607.2 MiB |
| iets, 1 worker | 1.75 s | 697.6 MiB |
| iets, 4 workers | 1.29 s | 942.4 MiB |

For the small kernel-only attribute, Nix was faster in the one-shot path checks: ARM **0.12 s** versus iets **0.59 s**, and x86_64 **0.17 s** versus **0.61–0.67 s**. Do not generalize the rootfs result to every attribute.

## Derivation parity

All three clients returned the following identical paths:

| System | Attributes | Derivation |
|---|---|---|
| aarch64-linux | rootfs, default | `/nix/store/1yip2y6y1sqf2gcxmk9csb3lgjzsl0rl-ext4-fs.img.drv` |
| aarch64-linux | kernel | `/nix/store/5rdm2aqyn6jc27yclyxcghzvgb3wvi2n-vmlinux-6.1.188.drv` |
| x86_64-linux | rootfs, default | `/nix/store/wb7gzbwn72isvak6sz0lw0nz8x8j5llb-ext4-fs.img.drv` |
| x86_64-linux | kernel | `/nix/store/v3f13dfl948xiw8sn7n7w8775vq0i194-vmlinux-6.1.188.drv` |

Both architectures were **evaluated**, not built or booted. Matching selected derivation paths does not prove evaluator equivalence for other expressions or build-output reproducibility.

## Failure output

All six representative failure runs exited **1**, and both clients emitted Nix `@nix` JSON log records with `--log-format internal-json --show-trace`.

| Failure | Nix | iets |
|---|---|---|
| Typo `rootfss` | Missing-attribute message and **“Did you mean rootfs?”**; no structured error code | `code=missing-attr`, session id; **no suggestion or `hint` field** |
| `networking.firewall.enable = "spike-invalid-boolean"` | Boolean type error; definition points into the temporary flake's Nix-store copy; detailed trace | `code=throw`; same option/type/value; definition points to the local disposable `guest.nix`; structured position points to nixpkgs' throwing site |
| Missing semicolon after `imports` | Syntax error, unexpected `=`, expecting `;`, source position 16:22 in store copy | `code=parse`; same syntax error and 16:22 position, mapped to local disposable `guest.nix` |

Iets adds useful structured codes and local-path provenance. **None of the three cases supplied a `hint` field**, and Nix gave the better typo suggestion here. The type error's `throw` code is generic, not a dedicated option-type category. Raw records and traces are preserved in `failure-summary.json` and `stderr.json`.

### Startup failure before evaluation

With fcnest's original `vm.overcommit_memory=0`, the unmodified iets executable could print its version but could not create the evaluator thread. The traced `eval -E 1` aborted with exit **134**, outside the normal structured-error path:

```text
spawn evaluator thread: Os { code: 11, kind: WouldBlock, message: "Resource temporarily unavailable" }
```

`startup.strace` shows a roughly **4 GiB virtual stack reservation**, followed by `mprotect(..., 4294971392, PROT_READ|PROT_WRITE) = -1 ENOMEM`. Physical memory was available; this was not evidence of 4 GiB resident consumption. The pinned `src/main.rs` explicitly uses the large demand stack for the evaluator thread. A temporary `vm.overcommit_memory=1` allowed the thread to start. **Both clients' measured runs used that same temporary setting**. Each benchmark script restored the original value in `finally`, and cleanup independently verified **0** before stopping the VM.

The stack failure is an integration blocker for a direct replacement under this VM's existing policy. This spike does not recommend a permanent overcommit-policy change or claim a smaller main-stack setting exists.

## Cleanup and verification

- **Passed:** 36 successful timed path/evaluation commands, 6 expected failure exits with captured diagnostics, 15 additional precise warm samples, native-execution audit, unchanged source hashes, Python syntax, and saved-evidence validation.
- **Failed as captured:** initial evaluator startup under the original overcommit policy. It was worked around temporarily, without rebuilding or patching the binary.
- **Not run:** image builds, remote builds, semantic conformance suites, cache invalidation after edits, and tests of current iets `main`. No performance claim covers those.
- Removed the roughly 70-MiB isolated spike directory (binary, caches, failure copies and temporary runner files) and its three explicitly identified Nix-store source copies. No broad Nix garbage collection or profile change. Immutable evaluation/store bookkeeping may reuse or add ordinary Nix derivation metadata; no store-wide cleanup was attempted.
- Trim completed; fcnest returned to about **3.6 GiB free disk**, and was stopped. `cleanup.txt` records source-copy deletion, disk space and `overcommit=0`.
- Existing Hearth image/build scripts, source flake, lock file and guest module are unchanged. Pre-commit/pre-push hooks are **skipped** because this checkout has none configured; full builds/tests are **skipped** for this data-only comparison. Whitespace and evidence validation run before the local results commit.

## Saved evidence and reproduction

`provenance.json`, `environment.json`, `source-hashes.json`, and `flake/` identify exactly what ran. `runs.json` holds all 42 primary commands, exits, outputs, time and RSS values; `summary.json` groups them. `precise-warm.json` / `precise-summary.json` hold the five-repeat warm follow-up. `stderr.json` preserves all corresponding stderr, and `native-audit.execve` preserves the fallback audit. `run-comparison.py` and `followup.py` are the exact VM runners, with a disposable path hard-coded intentionally.

To reproduce, use a separate directory in a Linux aarch64 environment with Nix, GNU time, strace and Python 3. Obtain the pinned release asset from `provenance.json`, verify its digest, and copy `flake/` plus the runners into `/home/cno.guest/hearth-iets-spike-20261018`. Record the original overcommit setting as `original-overcommit`; if the same allocation problem occurs, explicitly apply the temporary VM-only workaround before `run-comparison.py`. The scripts use isolated client caches, offline inputs and `finally` restoration. Resolve the locked inputs with Nix before running so a download is not included in timing. Preserve outputs before deleting only the disposable directory/store copies, trim, and stop the VM.

Validate the saved data without starting the VM:

```sh
python3 docs/experiments/iets-2026-10-18/validate.py docs/experiments/iets-2026-10-18
```
