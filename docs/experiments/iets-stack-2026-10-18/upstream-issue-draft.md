# Linux/aarch64: 4 GiB evaluator thread stack aborts under vm.overcommit_memory=0

Published as [numtide/iets#186](https://github.com/numtide/iets/issues/186) on 2026-10-18. This file preserves the approved draft; the posted issue additionally contains the complete [diagnostic launcher](stack-noreserve.c) and compile/run commands.

## Summary

The published iets 0.1.0 Linux/aarch64 binary aborts before evaluating even `1` on a 4 GiB VM with Linux's heuristic overcommit policy (`vm.overcommit_memory=0`). The native evaluator thread requests a 4 GiB stack without `MAP_NORESERVE`; making that reservation writable fails with `ENOMEM`.

Adding `MAP_NORESERVE` to that one allocation lets the **unchanged release binary** run under policy 0, preserving its full stack capacity and guard pages. This isolates the reservation strategy as the problem rather than a need for 4 GiB of resident memory.

## Minimal reproduction

Observed on Ubuntu 24.04, Linux `6.8.0-147-generic`, aarch64, 4 vCPUs, 4 GiB assigned RAM, about 3.5 GiB available RAM, and no swap. No flake, Nix installation, or build is needed for the failing expression.

On a Linux/aarch64 VM with that memory configuration and policy already set to 0:

```sh
workdir=$(mktemp -d)
cd "$workdir"
curl -fL -o iets \
  https://github.com/numtide/iets/releases/download/v0.1.0/iets-0.1.0-aarch64-linux
printf '%s  iets\n' \
  9b66d848a98d3d08825896b7771cb67174e023263581d134adc26e4f22b1959d \
  | sha256sum -c -
chmod +x iets
ulimit -c 0
cat /proc/sys/vm/overcommit_memory  # observed: 0; no sysctl change needed
./iets version                    # observed: iets 0.1.0
status=0
./iets eval -E 1 || status=$?
printf 'exit=%s\n' "$status"        # observed: 134
```

Expected: output `1`, exit 0.

Actual:

```text
thread 'main' (...) panicked at src/main.rs:28:10:
spawn evaluator thread: Os { code: 11, kind: WouldBlock, message: "Resource temporarily unavailable" }
```

For syscall diagnosis, run `strace -f -e trace=mmap,mprotect,clone,clone3 ./iets eval -E 1`. The relevant allocation in the failing trace, with addresses elided, is:

```text
mmap(NULL, 4294979584, PROT_NONE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) = <base>
mprotect(<base+8192>, 4294971392, PROT_READ|PROT_WRITE) = -1 ENOMEM
```

## Root cause

At release commit `2172bd4220ae9e80c13ee0f06d71221761923eff`, [main.rs](https://github.com/numtide/iets/blob/2172bd4220ae9e80c13ee0f06d71221761923eff/src/main.rs#L24) passes `MAIN_STACK` explicitly to `std::thread::Builder::stack_size`. [fiber.rs](https://github.com/numtide/iets/blob/2172bd4220ae9e80c13ee0f06d71221761923eff/src/parallel/fiber.rs#L19) defines that capacity as 4 GiB. The fiber stack path already uses lazy `MAP_NORESERVE` mappings, whereas the release's musl-created native thread stack lacks that flag.

Linux accounts for mappings becoming writable at `mprotect`; policy 0 can reject this large reservation. This is not evidence of 4 GiB RSS consumption. Also, `CommitLimit` / `overcommit_ratio` should not be interpreted as a hard policy-0 limit: the ratio governs mode 2. See the [kernel overcommit documentation](https://docs.kernel.org/mm/overcommit-accounting.html).

## Policy-0 experiment

A small Linux/aarch64 diagnostic launcher used parent-child ptrace to add **only `MAP_NORESERVE`** to the matching stack `mmap`, changing flags `0x22` to `0x4022`. It detached after the corresponding `mprotect` succeeded, before evaluator-thread creation. It did not patch the binary, shrink the stack, or write a sysctl.

The observe-only control still recorded `mprotect=-12` and exit 134. With flag injection, `mprotect` returned 0. Immediately afterward, `/proc/<pid>/smaps` showed an **8 KiB inaccessible guard**, a **4,194,308 KiB writable mapping**, and `nr` flags. Stack RSS was zero at that pre-execution observation.

All 31 probe commands had their expected outcomes, with policy 0 checked before and after every command:

| Probe | Result |
|---|---|
| Direct / observe-only startup; `RUST_MIN_STACK=8388608`; `IETS_FIBER_STACK_MB=16` | All four reproduce exit 134 |
| Flag-injected `eval -E 1` and `eval --help` | Both exit 0 |
| Locked Hearth NixOS flake: rootfs, kernel, default on aarch64-linux and x86_64-linux | All six derivation paths match fresh Nix 2.35.3 evaluations, with iets at both 1 and 4 workers; 18 successful evaluations total |
| Missing attribute, invalid NixOS boolean, missing semicolon | Exit 1 with `missing-attr`, `throw`, `parse` respectively |
| Finite recursion to depth 512, at 1 / 4 workers | Both return 512 |
| `let x = x; in x`, at 1 / 4 workers | Both exit 1 with `infinite-recursion` |

Flake probes used offline inputs, disabled evaluation caches, and disabled iets fallback. The locked nixpkgs revision was `26f4107e47e3ad0ffd0db220469ba83b6f6d96e8`. The highest command peak RSS was 980.1 MiB. These are smoke results, not repeated performance measurements or full evaluator-conformance evidence. The x86_64 targets were evaluated on the ARM host, not run as x86_64 binaries. Image builds and physical stack-exhaustion tests were not run.

## Proposed fix

Make native demand-stack allocation use the same lazy reservation strategy as the fiber path while retaining its capacity, inaccessible guards, and correct allocation lifetime. Possible approaches to assess:

- Allocate a guarded `MAP_NORESERVE` stack explicitly and supply it to the native thread API, retaining the mapping until that thread has joined and preserving required thread/runtime setup.
- Enter the demand evaluator through the existing fiber stack machinery from an ordinary host thread, if its startup and runtime invariants permit this.

The ptrace launcher demonstrates the allocation fix; it is not proposed as the shipped implementation. Neither source-level approach above has been implemented or validated by this experiment. Regression coverage should include policy-0 startup in a small Linux VM, both worker counts, deep demand evaluation, guard behavior, and stack cleanup. Allocation failure should ideally produce a diagnostic rather than an unconditional startup panic.

### Why shrinking the stack is the wrong workaround

`RUST_MIN_STACK` does not override the explicit Rust builder size, and `IETS_FIBER_STACK_MB` does not control this native-thread reservation; both were tested and still failed.

Changing `MAIN_STACK` itself would reduce a deliberate demand-path capacity. Its source comment explains that demand evaluation needs the same stack room at different worker counts. Reducing only the native stack could make an expression work at one worker count and overflow at another; reducing both paths would still lower supported demand depth. That changes evaluator behavior to work around an allocation-policy mismatch, despite the experiment showing the original capacity can be retained under policy 0.

A global switch to policy 1 is also unnecessary for the tested case. `MAP_NORESERVE` does not guarantee future physical memory, and policy 2 ignores it; the proposed fix and results here specifically address policy 0.
