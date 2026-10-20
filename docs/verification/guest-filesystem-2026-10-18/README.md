# Guest filesystem cutover evidence

Release status: **blocked**. Actual appliance qualification and the approved
x86_64 host/certificate gate remain open. No shared targets, source, evidence or
VM disks were deleted during this work. No installation, deployment, provider
enablement or VM reboot occurred.

The [implementation contract](../../plans/2026-10-18-guest-filesystem-isolation.md)
covers import, growth, identity and account writes, plus durable helper ownership
and reboot-only reconciliation after uncertain failure.

## Baseline proof

A host-only workspace copied from the preserved pre-cutover snapshot
`/tmp/hearth-p0-runtime2-source-20261018` received only the three new boundary
regressions. Its local path is recorded in `red-source-path.txt` and its original
manifest in `red-source-manifest.json`. The auxiliary workspace uses the same
host dependency declarations; its lockfile is resolved offline before the
locked test command. This is functional host evidence, not a full-workspace or
platform qualification claim.

All 3 tests failed at the intended observable external effects: `e2fsck` for
growth, `mount` for identity, and `unsquashfs` for import. See `red-runner.log`.
The command used a serial offline release build and the existing shared guest
target. The bounded window ended without a capacity stop; guest minimum free
space was 1,912,500,224 bytes. Host samples are in `red-capacity.json`.

## Final fixture verification

The frozen host-only candidate recorded in `green4-source-manifest.json` and
`final-source-path.txt` passed 110 Rust tests, strict all-target host Clippy
(`-D warnings`), and 10 Python controller fixtures on aarch64 Linux. All 42 source
and script files match the shared checkout after verification; rustfmt check
passed. The CLI binary target selected 0 tests and contributes nothing to the
110 count. See `green4-runner.log` and `shared-final-check.json`.
The source-manifest SHA256 is
`2c9ac0eed236a41bdae05eb7583ec71eef2c2b7d8809eaab7cd2643c0a0e70a5`.
Host minimum free space was 4,409,892,864 bytes; guest minimum was 1,871,593,472 bytes.
Both remained above their 4 GiB/1 GiB floors. This is insufficient headroom for
substantial image qualification.
`final-source.tgz` retains the exact source archive; its original auxiliary
Cargo.lock is replaced by offline resolution before tests, as shown in the
runner. No claim that the auxiliary lockfile is a complete workspace lock is
made. The original source manifests include that pre-resolution lockfile.

Commands, after an offline auxiliary lockfile resolution:

```
cargo test --release --locked --offline -j1 -p hearth-host --all-targets --no-fail-fast -- --test-threads=1
cargo clippy --release --locked --offline -j1 -p hearth-host --all-targets -- -D warnings
python3 -B scripts/test_filesystem_helper.py
```

Earlier attempts are retained rather than hidden: `green` failed compilation
because two ownership calls used the wrong Rust namespace; `green2` passed 108
tests and failed strict unknown-field parsing plus an outdated zero-inventory
fixture assertion; `green3` passed 110 tests but failed one collapsible-if lint.
All were corrected without relaxing checks; `green4` passed all steps.

`controller-mutations/evidence.json` records 10 controller GREEN tests and seven
independent selected-test RED proofs: forced KVM, readonly source, token binding,
response bound, request bound, fixed environment and exact worker sentinel.
Mutations ran in isolated copies. The final helper source matches that evidence;
its Rust source snapshot predates the small namespace/lint corrections and is
not represented as the final Rust identity.

The global incomplete-helper fixture verifies that start, resize, clone, create,
delete and import refuse uncertain disk ownership, same-boot reconciliation is
refused, and reboot reconciliation preserves failed scratch and growth intent.
Reboot here is a FakeSys boot-identity change, never a real VM reboot.
An additional isolated mutation that removes this global ownership guard was
initially held when Mac Data fell to about 3.74 GiB. After capacity recovered and
the native chat explicitly released a guarded slot, it selected 1 test and
failed at `host.start("beta").is_err()`. The byte-pinned original then selected
1 test and passed after explicit recompilation. No shared source or targets
were deleted. See `ownership-proof-status.json` and the ownership runner logs.

The first original rerun took 0.03 seconds and reused the mutant artifact; it
failed and is **not** GREEN evidence. Updating only the owned temporary
original's source mtimes forced an 11.25-second rebuild and valid GREEN. Both
attempts are retained. Future mutation proofs sharing a target directory must
establish original recompilation rather than assume that switching source
directories invalidates Cargo's artifacts.

The two guarded proof attempts stayed above their floors: minimum host free
space was 4,353,134,592 bytes and minimum guest free space was 3,115,708,416 bytes.
All 42 shared source/script files still matched the original frozen candidate.
The earlier `final-status.json` and `ownership-unrun-*` files retain the prior
capacity-hold receipt and preparation; the later proof status supersedes their
unrun disposition. Capacity remains volatile and must be rechecked for any new
job. The compiler slot was explicitly released with no owned jobs remaining.

No real appliance, privilege-drop/device/cgroup/TAP/guest-boot acceptance or
complete workspace qualification ran. Root post-edit drift guard passed;
shared-tree doctor reported 0 fatal/0 warning. Commit hooks and push checks were
skipped because neither commit nor push was attempted.

## Runtime prerequisites inspected

Read-only fcnest inventory found no guestfish, QEMU system binary, supermin,
Python guestfs binding or fixed appliance in the standard locations. Python3,
systemd-run/systemctl and /dev/kvm exist. Free guest space at inventory was
2,086,461,440 bytes. No appliance acceptance is inferred from /dev/kvm existing.

The dedicated x86_64 KVM/ZFS destination and five-minute machine-scoped
certificate issuance path have not been supplied. That gate remains blocked.
