# Running iets with fcnest's original memory policy

**Result:** the unmodified iets 0.1.0 release works with `vm.overcommit_memory=0` when a small diagnostic launcher adds `MAP_NORESERVE` to its OS-thread stack reservation. The full 4 GiB stack and 8 KiB inaccessible guard remain. All six Hearth derivation paths match Nix at both one and four workers. **Hearth's build path is unchanged; the spike is removed and fcnest is stopped.**

This follows the [initial comparison](../iets-2026-10-18/README.md), which temporarily used policy 1. No sysctl was written in this follow-up. The launcher is saved here for reproduction; it is not installed or wired into any build script.

Upstream report: [numtide/iets#186](https://github.com/numtide/iets/issues/186), posted 2026-10-18 with the complete diagnostic launcher and policy-0 reproduction commands. The [approved draft](upstream-issue-draft.md) is retained locally; the published issue also includes [stack-noreserve.c](stack-noreserve.c) verbatim.

## Cause

The pinned [main.rs](https://github.com/numtide/iets/blob/2172bd4220ae9e80c13ee0f06d71221761923eff/src/main.rs#L24) explicitly passes `MAIN_STACK` to Rust's thread builder. [fiber.rs](https://github.com/numtide/iets/blob/2172bd4220ae9e80c13ee0f06d71221761923eff/src/parallel/fiber.rs#L19) defines it as 4 GiB so the demand path has the same stack capacity at different worker counts. Its fiber mappings already use lazy reservations; the release's musl-created OS-thread stack does not.

The observe-only control recorded:

```text
mmap length=4294979584 protection=PROT_NONE flags=0x22
mprotect guard_prefix_bytes=8192 writable_bytes=4294971392
result=-12 (ENOMEM)
```

The process then panics in `spawn evaluator thread` and aborts with exit **134**. At the start, the 4 GiB VM had about 3.5 GiB available RAM and no swap. This is a rejected virtual-memory reservation, not evidence that iets consumed 4 GiB of RAM. The kernel's [overcommit documentation](https://docs.kernel.org/mm/overcommit-accounting.html) describes policy 0's heuristic refusal of obvious overcommits and accounting at `mprotect`. `CommitLimit` / ratio 50 must not be treated as a hard policy-0 limit: the ratio controls mode 2.

Both `RUST_MIN_STACK=8388608` and `IETS_FIBER_STACK_MB=16` still produced the same startup abort. Neither overrides this explicit native-thread stack size. Reducing a fiber stack is therefore the wrong control for this failure.

## Working diagnostic launcher

[stack-noreserve.c](stack-noreserve.c) traces only its own child at startup. On Linux aarch64 it matches the first private anonymous `PROT_NONE` mapping of 4 GiB plus small guards, adds `MAP_NORESERVE` (`0x22` becomes `0x4022`), and waits for the corresponding `mprotect` to succeed. It records the mapping and detaches before the evaluator thread is created. It does not rewrite the executable, shrink the stack, trace evaluation, require root, or change the system policy.

The successful control recorded:

```text
STACK_MAP bytes=4294979584 old_flags=0x22 observe=0
STACK_MAP added=MAP_NORESERVE new_flags=0x4022
STACK_MPROTECT guard_prefix_bytes=8192 writable_bytes=4294971392
STACK_MPROTECT result=0 patched=1
```

`/proc/<pid>/smaps` immediately afterward showed an **8 KiB `---p` guard**, a **4,194,308 KiB `rw-p` mapping**, and `nr` flags on both. Stack RSS was zero at that observation, before execution on the stack. Later evaluation's resident memory remained bounded: the largest command peak was **980.1 MiB**, not 4 GiB. The exact binary SHA256 stayed unchanged.

This is a version-specific Linux aarch64 workaround, tested with Yama `ptrace_scope=1` and parent-child tracing. It is not a general launcher or a production integration. It leaves actual memory use subject to available RAM; lazy reservation does not guarantee future pages. Policy 2 ignores `MAP_NORESERVE`, so this is not a policy-2 fix. No exhaustive stack-overflow, signal, sanitizer, or evaluator-conformance testing was performed.

An upstream fix should make the native demand stack use the same lazy reservation strategy as the fiber demand stack while preserving its capacity, guards, and cleanup lifetime. One possible implementation is an explicitly allocated guarded stack passed to the native thread API; moving the demand entry onto the existing fiber machinery is another design to assess. Neither was implemented in this spike. Simply lowering `MAIN_STACK` would alter a deliberate evaluator invariant and needs separate testing.

## Verification

`run-probes.py` saved **31 commands** with expected outcomes:

| Check | Result |
|---|---|
| Direct startup, observe-only launcher, two environment controls | All reproduce exit 134; observe-only captures `mprotect=-12` |
| Wrapped expression `1` and `eval --help` | Both exit 0 |
| rootfs, kernel, default; aarch64 and x86_64; Nix and iets with 1 / 4 workers | 18 successful evaluations; each of six paths matches the prior comparison and fresh Nix |
| Missing attribute, invalid NixOS boolean, missing semicolon | All exit 1; structured codes `missing-attr`, `throw`, `parse` |
| Finite recursive expression at depth 512, 1 / 4 workers | Both return 512 |
| Self-reference `let x = x; in x`, 1 / 4 workers | Both exit 1 with `infinite-recursion` |
| Policy, source files, release binary | Policy 0 before/after every command; original source and binary hashes match afterward |
| Compilation | Linux GCC `-std=c11 -O2 -Wall -Wextra -Werror` passed |

Clients used the same cached locked nixpkgs input, offline mode, and disabled evaluation caches. Iets fallback was disabled with `IETS_NO_FALLBACK=1`; no separate exec audit was performed in this follow-up because its launcher already uses ptrace. Commands had a 150-second timeout and sampled 2 GiB process-tree RSS guard; neither fired. GNU time supplies command wall time and peak RSS. Samples are single runs for smoke evidence, not a repeated benchmark. In particular, the first one-worker ARM rootfs run took 6.39 s, whereas the equivalent default attribute later took 1.36 s; these data do not establish a new speed ratio.

Image builds, boots, remote builds, current upstream main, full conformance tests, and physical stack exhaustion are **not run**. The C launcher was compiled in Linux, not on the macOS host. Pre-commit and pre-push hooks are **skipped** because Hearth has none configured. Saved evidence validation, Python syntax, and staged whitespace checks pass before the local results commit.

## Reproduction

Use a disposable Linux aarch64 directory; do not replace `nix` or alter Hearth's flake. Obtain the pinned release asset, check its SHA256, and compile the launcher:

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror stack-noreserve.c -o stack-noreserve
ulimit -c 0
cat /proc/sys/vm/overcommit_memory  # this reproduction expects 0
./stack-noreserve --observe-only ./iets eval -E 1  # expected exit 134
./stack-noreserve ./iets eval -E 1                 # expected output 1, exit 0
IETS_OFFLINE=1 IETS_NO_FALLBACK=1 ./stack-noreserve ./iets eval \
  --workers 4 --no-cache --raw /absolute/disposable/flake#packages.aarch64-linux.rootfs.drvPath
```

Release: `https://github.com/numtide/iets/releases/download/v0.1.0/iets-0.1.0-aarch64-linux` (9,009,832 bytes). SHA256: `9b66d848a98d3d08825896b7771cb67174e023263581d134adc26e4f22b1959d`. Commit: `2172bd4220ae9e80c13ee0f06d71221761923eff`. Nix: 2.35.3. Locked nixpkgs: `26f4107e47e3ad0ffd0db220469ba83b6f6d96e8`.

For all probes, recreate `/home/cno.guest/hearth-iets-stack-spike-20261018`, place the executable, launcher and `run-probes.py` there, and copy the three source files from the preceding experiment's `flake/` into its `flake/`. Resolve the locked inputs beforehand with Nix. The runner checks the release digest and policy 0; its only expected command failures are the controls and intentional evaluator errors. Preserve `results/` before cleanup.

## Cleanup and evidence

`cleanup.txt` records deletion of the **9,451,685-byte** disposable directory, including the downloaded binary, launcher, failure copies and temporary results. Its exact source-only store copy was hash-checked and deleted; no broad GC, profile, global Nix config, or build-path change was made. Trim reported 3.5 GiB; disk free returned to 3.6 GiB. Policy remained 0 before and after cleanup. `vm-final.json` records **Stopped**, 4 vCPUs and 4 GiB assigned RAM. Previous CLI-probe recordings were preserved.

`runs.json` includes commands, outputs, errors, timing, RSS, and policy observations; `environment.json` records versions, binary/source hashes and meminfo. `summary.json` records all 18 path checks. `papercuts.md` captures the startup failure. Validate saved evidence without starting the VM:

```sh
python3 docs/experiments/iets-stack-2026-10-18/validate.py
```
