# Shirudo for Hearth hosts

**Status:** assessed 2026-11-24 and recorded at the owner's request. **Not adopted.** Revisit only when both triggers under "Revisit when" hold.

## Evidence and limits

- **Shirudo:** `shirudo-dev/shirudo` at `696a3da4efe14b1b9c2d9506121ead226777ea7c` (2026-11-24). Read: `README.md`, and under `Documentation/`: `operate/plan/system-requirements.rst`, `operate/maintain/upgrade.rst`, `operate/deploy/deployment-checklist.rst`, `operate/run/attest.rst`, `start/faq.rst`, `start/how-it-works.rst` and `security/threat-model.rst` (searched, not read in full). Also the OpenAI and Cisco/Isovalent announcements of 2026-11-23, through summaries only.
- **Hearth:** `origin/feat/integration-candidate` at `58ee594e`.
- **Runtime:** none. Nothing was built, installed or run.

## What Shirudo is

OpenAI and Cisco (Isovalent) announced it on 2026-11-23. It is licensed BSD-2-Clause. The README calls it pre-release, and it has no tagged releases.

An operator signs small BPF programs, which Shirudo calls upatches. The kernel checks each signature against a sealed keyring before loading it. Every load and unload extends a per-boot TPM register, and `shirudo attest` returns TPM-signed evidence that a verifier checks offline. Upatches can block a vulnerable kernel path at an LSM or trampoline hook, and the README also names policies for containers, Pods and LLM agents.

Three facts decide the fit:

- **Loading an upatch needs no reboot; adopting Shirudo does.**
  - Production targets need a bpf-next kernel with the signed-loader ABI and Shirudo's own kernel patches. `system-requirements.rst` lists them and says there is no compatibility mode and no fallback for an older kernel.
  - They also need TPM 2.0, systemd 256 or newer, and a systemd initrd built by dracut.
  - `upgrade.rst` says a new kernel needs a new initrd, a new UKI and a reboot.
  - Hearth's architecture targets NixOS hosts, whose initrd is not built by dracut.
- **No person approves each upatch.** The announcement says operators approve each one. In the docs, the operator's signature is the authorization. The only "approved" item is the config root that attestation compares against (`attest.rst`).
- **KVM is not in scope.** The docs do not name KVM or guest-to-host escapes as targets. Our reading, which is untested: a guest reaches KVM through VM exits, not system calls, so the hooks upatches attach to are mostly off that path.

## Fit against the three proposed uses

| Proposed use | Finding |
|---|---|
| Cover a kernel or KVM CVE until a maintenance window, without a reboot | The cost is real. Hearth has no memory snapshots (`docs/BRIEFING.md`), and `docs/DESIGN.md` rules out moving a machine without a reboot, so a host reboot stops every machine on it. Synced data survives a reboot: measured at `30f993f2` with workarounds and not rerun on the merged code (`docs/plans/2026-11-23-product-path.md`). But adopting Shirudo means running a patched, non-mainline kernel on hosts that have not yet qualified on a stock one: Phase 0 has not run and hosting is undecided. "Reboots under our control" is already a host requirement. KVM bugs are likely out of reach (above). |
| Watch Firecracker processes for process launches and network activity | Mostly covered already. Each VMM runs under the same-version jailer with a per-slot UID ≥ 65536, a chroot, and cgroup v2 `memory.max`, `memory.swap.max=0` and `pids.max`. `crates/hearth-host/src/jail.rs` never passes `--no-seccomp`, so Firecracker's default seccomp filters apply. Where a host runs `hearth-egress`, guest traffic leaves through it. Shirudo would add visibility, not a new barrier. |
| Copy its process: proposal, person's approval, signed and recorded change | The two sides differ on two points. Hearth's approval paths ask a person, except for actions inside the machine in a thread's `auto` mode (`docs/plans/slice-threads.md`). Shirudo's docs have no such step. Hearth's journal is hash-chained, not signed (product-path claims table). |

## Ideas to borrow without Shirudo

- **A would-deny report before tightening egress.** Approved names only add exact names (`crates/hearth-egress/src/allowlist.rs`), so a dry run matters only when someone narrows the operator's base list, for example by dropping a wildcard. The proxy already logs every name. Counting what the proposed list would refuse is a `hearth-egress` change. Not planned.
- **TPM attestation of host state for hosted tiers.** Phase 0 qualification asks whether a host works. Attestation asks what is running on it. That matters once people depend on hosts they do not control (Phases 5 and 6). `crates/hearth-control/src/owned_snp.rs` already checks AMD SEV-SNP evidence for owned model compute. Whether the Phase 0 host has a TPM has not been checked.

## Revisit when

Both hold:

- Shirudo runs on a mainline kernel through a supported path that a NixOS host can build.
- Hearth runs hosts that other people depend on.
