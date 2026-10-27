# Heartbox replacement — qualified and deployed

Heartbox owns disposable execution through Hearth's native Firecracker/ZFS and
person-authenticated SSH/vsock paths. The AgentBox runtime adapters are removed.
The real native journey passed, and the former Hearth lab's installed AgentBox
entry points and npm/Hub code are retired with an offline rollback copy.

Live deployment followed at 17:02 UTC: Control, Host and CLI were upgraded and
the live database migrated from schema 49 to 60. Health/readiness, login routing,
host RPC and integrity checks passed. The subsequent [Fleet activation](activation.md)
configured a clean workspace/image, reprovisioned the legacy owner account, fixed
a supervisor renewal regression, and completed a real live-model worker through
verified publication and deletion. PostgreSQL now uses a durable internal-SSD
data disk with its original durability/fencing settings. See [deployment](deployment.md).

## Current source and checks

The serving Control now uses source013: the narrow renewal correction passed
10 supervisor and 17 native-adapter tests, with a removed-fix red proof. Host
and CLI remain at source012. [Activation](activation.md) records the exact new
binary/source hashes and real-model evidence. The source012 inventory below
describes the original native qualification.

Candidate base: `7d873b6e5db877da17894a2e695260def64f9118`, plus the recorded
34-file pre-existing Pact/native/OptChat input overlay. Those input edits are
not Heartbox work. Only owned changes were integrated into `/Users/cno/hearth`
on shared HEAD `c47ec5c49c20229b0b537d95f12d6f3097c875d2`; before-images and
per-file integration receipts are preserved. All **615 source012 snapshot
files (including 528 Rust/Cargo files)** matched the shared checkout after live qualification.

- Source012 archive SHA-256: `2a441fdc6df299551b8ab72857707bf63900f5ece603e1ef8dc84baa9e6328c8`.
- Native host executable: `5456c373704077571b480e2cd979564187845aa8dcb8c03fa90d9889b0866121`.
- Real journey executable: `1a2616d2d7544d84af0faec53ce792ba18511d62f5bbdd33059db46b7a3b7893`.
- Current native application adapter: **17/17 passed**; related host presence,
  create-failure, recovery and certificate/RPC tests: **38/38 passed**.
- All **137 distinct affected fleet cases** passed across the scoped 005/006
  runs, including the corrected retention upgrade fixtures (**11/11**). This
  is not a claim that one latest all-suite run executed 137 cases.
- Current control/host all-target Clippy inventory completed with **nine
  pre-existing control warnings**, no new host warning. The strict warning
  gate did not pass. Scoped hooks and independent owned-text-patch scans are
  recorded separately; skipped hooks are not counted as passed.
- [Workspace](workspace/README.md), [removed/restored guards](guards/README.md),
  [partial-create presence](presence/README.md), and [source review](source-review.md)
  retain their exact commands, failures and green proofs.

Linux builds used existing `fcnest`, one compiler job, offline dependencies and
three package opt-level 0 variants to avoid another checkout's cached OptChat
ABI. No Mac Rust compilation occurred. The later source013 supervisor change and its exact additional checks are
recorded in the activation report.

## Real native qualification

[Manifest](live/evidence/real-heartbox-882e2ee6-d076-419e-af69-2a09b099f957/manifest.json)
and [test output](live/evidence/live-20261025T154304Z/test.log): **1 passed,
0 failed**, one selected real test, **245.03 seconds**. This ran actual Control,
App, PostgreSQL, Firecracker/ZFS, pinned root RPC and person-bound SSH/vsock.
The model was a deterministic local fixture; this is not live-model or OIDC proof.

The isolated host used Ubuntu 26.04 minimal, systemd 259, nested ARM KVM, two
host vCPUs and 2304 MiB RAM. Each of the three guests used one vCPU, 256 MiB
RAM and a 2 GiB disk. All original worker/test timeouts remained unchanged.
The image source SHA-256 is `e87dbf44a7948adab61d8b87b98eb330004344d45b3420f732ef3042bf147f25`;
the kernel is `25f2fc706353ec64fe3f822e1846c92e1d9bbb9886d84e7aeeed1d21f1a11cd9`.

The manifest proves two simultaneous real workers with distinct boot IDs,
PIDs, host keys and ZFS datasets. Both executed as **alice/UID 2000**, reported
**NoNewPrivs=1**, clean credentials/environment and blocked external TCP.
A real framed exit86 retained ordinary nonzero command evidence. Complete
bundles produced independent proposals; verification/publication serialized;
receipts and bundle checksums survived actual worker deletion. The final
native inventory has only the stopped canonical machine
`fdae6a94-f1b3-4419-a06e-119c1775d2f9`; both worker datasets are absent and no
VMM, helper or tracer remained. The canonical disk, database, artifacts and
operator state are retained. Private recovery copies are outside this checkout.

## Egress observations

The native CLI was forced into one persistent namespace with **lo plus its
managed TAPs, no uplink and no external route**. Management SSH and the
controller stayed outside it; filesystem units retained PrivateNetwork and
AF_UNIX-only restrictions. [Observation](live/evidence/live-20261025T154304Z/observation.json),
[host syscalls](live/evidence/live-20261025T154304Z/host-syscalls.log),
[controller connections](live/evidence/live-20261025T154304Z/controller-connect.strace)
and [packet headers](live/evidence/live-20261025T154304Z/packet-headers.log)
contain endpoints, not packet payloads.

| Surface | Observed |
| --- | --- |
| Controller IPv4 | Only 127.0.0.1: pinned SSH 19022 and local model/SSH relay listeners; PostgreSQL used Unix sockets. |
| Native host CLI | Guest SSH at 172.30.0.6/.10/.14:22; the deliberately blocked calibration 198.51.100.1:443 returned -101. |
| Worker external probe | Both real payloads attempted the reserved external TCP destination and reported denial. |
| Packet headers | Private 172.30.0.x traffic and link-local IPv6 multicast ; 298 captured, 337 received by filter, 0 kernel drops reported. |
| Final namespace | Only lo, no IPv4 routes. Both tracers exited 0. |

No successful external connection was observed. These are measured lab results,
not a claim that every production host has already received this namespace
configuration. The original AgentBox source/privacy/egress audit is preserved
in the task's separate durable audit directory.

## Retirement and retained storage

[Retirement receipt](live/agentbox-retirement.json): after native qualification,
six active paths were moved under the private offline rollback directory
`/var/lib/hearth-abx01a16/retired-agentbox-01a1722f-20261025`: the CLI, its npm
module tree/manifests, and old AgentBox qualification executables. The installed
package was `@madarco/agentbox 0.33.0`. No vendor uninstall script was executed.
The known Hub/Docker lab units were already absent/inactive; we do not claim
this retirement stopped previously running services.

All 404 recorded metadata entries for operator history, contexts, artifacts,
verification, images and Docker diagnostic storage remained unchanged. General
Node/Docker utilities remain available for explicit historical recovery. Restore
recorded moves in reverse only after checking destinations; do not auto-start
legacy services. Historical AgentBox database rows were never relabeled.

## Failed attempts and maintenance

Initial library checking failed on a database wrapper type and non-Send watch
borrow; those were corrected before subsequent successful checks. Earlier
native fixture cleanup authorization and audit binding failures were corrected;
retention fixtures under the old schema were corrected without changing timeout
assertions. Earlier combined-run timeouts and all removed-guard red results stay
in their historical logs rather than being called passes.

The external-backed runtime repeatedly failed the unchanged capacity guard;
a 2,976-byte ext4 write/fsync took 57.55 s. Fast /tmp results were tmpfs and are
excluded. Automatic approval review rejected an early import retry. A later
600s native copy timed out and its exact import was recovered with supported
commands after checking writers. The user approved a shared-VM restart; it
returned via a non-force Lima stop but PostgreSQL reported interruption and
needed recovery. Recovery completed with fsync/full-page-writes enabled; the
live control/Dex/PostgreSQL services and all original pool GUIDs were restored,
and healthz returned ok. The restart did not fix storage latency.

A fresh SSD lab measured 1.9 ms for ext4 fsync. Its first full OS image reached the
4GiB host reserve while copying public assets; the copy was stopped, only its
incomplete public staging file was cleared, and all setup/failure records were
archived before replacing that empty lab with a verified minimal Ubuntu image.
The idle builder was cleanly stopped for memory headroom and restored afterward.
The qualified lab is cleanly stopped with its canonical/history retained.

The first checksum-verified image stream failed at the filesystem helper:
systemd 259 needed its documented login-less UID 1999999 account. The existing
ARM nested ITS-off QEMU workaround was also applied. A real lab reboot preceded
supported filesystem reconciliation and exact image recovery. Normal image
import then passed in 20.02 s. No filesystem marker was manually removed and no
uncertain resource was silently adopted. Initial observer preflights failed on
an unsupported CLI option and userspace pointer decoding; no journey started
until its blocked positive control appeared in the trace.

## Completion scope

The [completion audit](completion-audit.md) maps the original requirements to
source and runtime evidence. The initial native qualification was followed by
the user-authorized [live deployment and migration](deployment.md). The serving
instance now uses the new binaries and schema 60. [Fleet activation](activation.md)
has completed a real live-model publication and worker deletion. No commit,
push or broader physical-host release qualification
is claimed.
