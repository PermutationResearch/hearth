# Live Heartbox deployment — 2026-10-25

**Follow-up completed:** [Fleet activation](activation.md) resolved the project/image
and legacy-owner blockers, deployed the supervisor correction and verified a real
live-model publication/deletion cycle. The sections below describe the initial
17:02 UTC deployment checkpoint.

The serving `lima-hearth` installation was upgraded after the user requested
“redeploy and migrate.” Its Control, Host and operator CLI now use the qualified
source012. The live `hearth_live` database moved from schema **49 to 60**.
The stop request to successful service start took **119.12 seconds**.
Dex and PostgreSQL stayed running. No production guest was started.

This deploys the native backend and schema. **Fleet dispatch remains disabled**:
the existing configuration has no fleet project, repository/seed or clean-image
mapping. The existing console directory, model settings, OIDC configuration and
all other control configuration bytes were preserved. No configuration values
or project identities were invented.

## Source and installed artifacts

Source archive SHA-256:
`2a441fdc6df299551b8ab72857707bf63900f5ece603e1ef8dc84baa9e6328c8`.
All 615 preserved source files matched before the Linux build. The shared tree
was not synced into the builder. Source012 includes the previously recorded
Pact/native/OptChat input overlay; this was not a deployment of newer unrelated
shared-checkout work. Control, Host and OptChat used the same per-package opt-level 0 profile
as native qualification; remaining release dependencies stay optimized.

| Installed executable | SHA-256 |
| --- | --- |
| `hearth-live/bin/hearth-control` | `9a94cd009a69b20eb5d357d8ce5aadb93bac8f5e4f60670a41430c17f026b65e` |
| `/usr/local/bin/hearth-host` | `5456c373704077571b480e2cd979564187845aa8dcb8c03fa90d9889b0866121` |
| `hearth-live/bin/hearth` | `e48a5b521d467c18bf794a94b08b3d6a787c9edc0ef70551da7051777da8964d` |

The Control process executable was hashed through `/proc/<MainPID>/exe` and
matched the staged artifact. The CLI help includes the fleet commands. Existing
filesystem helpers, VM disks and credentials were not replaced.

## Migration and history proof

Before stopping serving, a private backup was restored into restricted database
`heartbox_rehearsal_01a1722f`. The new binary applied migrations 50–60 there and
verified both integrity chains against the saved audit anchor. All 12 checked
history-table digests matched the backup. The staged executable also loaded the
unchanged live configuration and read its audit head before cutover.

Immediately before stopping, serving had zero running threads, zero waiting
approvals, one Control process and zero VMMs. After a fresh final backup, all
three binaries were installed using target-filesystem temporary files and atomic
renames, with a filesystem sync. The normal owner-role `migrate` command applied
all 11 pending migrations in its normal single transaction. No checksum guard
was bypassed. All **59 recorded migration checksums** match source012 (migration
number 48 is intentionally absent from this source's registered sequence).

Both chains and all 12 history-table digests matched again before serving was
started. The retained audit head is
`32:794eb1370f7ea96202954c5f1db15ce18945a7e886fea985ca2a52361b41827f`.
This preserves the original six threads, 66 events, 15 model calls and 32 audit
rows, as well as the other checked identity, grant, certificate and memory rows.

Migration 51 intentionally quarantined the one legacy machine account. It
requires an explicit machine-owner reprovisioning action before guest use; no
account rewrite or privilege bypass was performed. Migration 60 admits native
Heartbox, blocks new AgentBox environments and preserves historical identities.

## Live checks

[Verification receipt](deployment/verification.json),
[cutover](deployment/cutover.json), [rehearsal](deployment/rehearsal.json) and
[completion checks](deployment/completion.json) record:

- Health, readiness and the existing console: HTTP 200; the console was present.
- Actual browser `/auth/web/login`: HTTP 303 to Dex `/dex/auth`; Dex discovery: 200.
- Mac-forwarded health, readiness and Dex discovery: HTTP 200.
- The actual enrolled `local` host answered via pinned SSH with images/capacity.
- New `resource_presence` RPC returned true for the canonical resource and false
  for an absent name. Both calls were read-only.
- Both audit/journal chains verified against the pre-migration anchor after start.
- Control, Dex and PostgreSQL are active; no service warnings were returned by the
  scoped journal query. The canonical machine remains stopped; no VMM was started.

The saved browser cookie had expired before deployment, so no fresh authenticated
session or full OIDC sign-in is claimed. An early probe misread the cookie jar
and printed an expired cookie in its error output; subsequent probes log no
credentials. Another early login probe omitted the CLI route's required query
fields and correctly received 400; the corrected browser-route check passed.
Those probe failures are retained outside the public checkout. No production
model call, worker lifecycle or broad release test was run during deployment;
the earlier actual native two-worker qualification remains the lifecycle proof.

## Recovery material

The final private backup is retained on the runtime at
`hearth-live/backups/heartbox-01a1722f-final/`, with an off-VM copy in the task's
private recovery directory (0700 parent, 0600 archive). Both archived members
were checked against the [manifest](deployment/final-backup-manifest.json).
It contains a PostgreSQL custom dump, original executables, control state,
configuration, existing console and host metadata. No backup secrets are in
this public evidence directory.

The same-pool recursive disk snapshot
`hearth@heartbox-deploy-01a1722f-20261025` is retained. This is a local disk
restore point, not a portable ZFS stream export. The qualification lab and
retired AgentBox diagnostics/history remain intact.

Schema rollback requires stopping all serving instances, restoring the exact
final database dump and saved application state/config/binaries, verifying the
saved integrity anchor, then starting the old binary. Do not merely start a
schema-49 binary against schema 60. Any post-cutover writes must be preserved
before a deliberate database restore; no automatic destructive rollback was
performed. See the existing upgrade/rollback runbook.

No source commit or push was executed. The rollout did not install the lab's
namespace policy on every production host. Dispatch must be explicitly mapped
and its host prerequisites/policy qualified before enabling it.
