# Completion audit

Objective: own disposable execution as Heartbox and remove AgentBox. This audit covers
the backend replacement, source integration, real native qualification and
retirement of the prior qualification installation.

| Original requirement | Authoritative evidence | Result |
| --- | --- | --- |
| 1. Native lifecycle/execution with durable exact ownership before effects | Current fleet/heartbox, service/heartbox and threads/heartbox source; 17 adapter tests; real two-worker manifest | Achieved |
| 2. Prepared clean image, complete per-person bundle, no ambient credentials | Pinned image/kernel; workspace checksum red/green; real UID 2000, NoNewPrivs and no-secrets output | Achieved |
| 3. Replace AgentBox composition while preserving scheduler, leases, artifacts and publication | Zero AgentBox references in production control/host Rust; 137 scoped fleet cases; real overlap, two proposals, serial publication and actual deletion | Achieved |
| 4. Forward migration without relabeling legacy rows | 0060_heartbox; fresh/upgrade tests 2/2; corrected retention upgrade 11/11; backend immutable/insert guards | Achieved |
| 5. Active configuration, tests, runbook and terminology | fleet.heartbox config; native test/harness replacement; Heartbox runbook; prior runbook retirement pointer; web/src search | Achieved |
| 6. Meaningful regression proofs and genuine native egress/lifecycle cycle | Workspace and guard proofs, partial-create red/green; 245.03 s real journey; calibrated syscall/packet/controller logs; only stopped canonical remains | Achieved |
| 7. Retire installed AgentBox preserving history/rollback; integrate only owned source | Retirement receipt: 6 moves, 404 preserved entries; offline rollback; integration before-images; 615 current snapshot files match tested source012 | Achieved |

Evidence boundaries: the model was deterministic and seeded identity was used,
so that initial lab result alone implies no live-model/OIDC or physical NixOS
qualification. The later [activation](activation.md) adds an authenticated owner
session and a real worker with three successful live model calls, verified
canonical publication, durable artifacts and independent host deletion proof. Ordinary
all-target Clippy completed with nine baseline warnings; strict Clippy did not
pass. Historical failures are retained. The serving instance remains healthy
with Fleet now configured and the legacy owner account reprovisioned. After
initial qualification, the user authorized the
[live deployment](deployment.md): Control/Host/CLI were installed and schema
49 migrated to 60 with backup, rehearsal and history verification. No commit or
push was executed. The native canonical disk and fixture history remain intact
in the stopped lab, with private recovery outside the checkout.
