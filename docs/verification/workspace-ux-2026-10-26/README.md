# Workspace navigation, tasks and knowledge UX — 2026-10-26

Local qualification passed: 453 tests across 52 console files, application and
browser-test TypeScript, and a production console build. A follow-up keyboard regression also failed before fixing focus on reopen.
The three navigation/
board regressions failed against the old implementation; six AI workflow cases
failed before implementation and then passed (the read-only case already passed).

Build, Knowledge and Manage fold independently with persisted browser preferences.
The desktop sidebar closes and reopens with focus restoration. Mobile retains its
modal drawer, Escape, focus return and background inertness. Task numbers no
longer shrink into separate lines; empty columns are optional. Stopped claims
say Needs attention and explain why. Existing tasks and claims are not rewritten.

Notes, Skills and Rules explain their purpose and scope in plain language, with
manual fields and technical help available by disclosure. Explicit Draft with AI
starts an ordinary builtin-provider conversation in Ask mode with a 20,000-token
thread budget. Existing model, tool approval and budget behavior applies; this
is not a separate model runtime or a guaranteed dollar-spend ceiling. Drafts
remain in conversation history and offer open/stop controls. No call starts on
page load. Personal-note drafting identifies the team conversation used; the
note still saves through the personal endpoint.

Only a completed turn with readable typed JSON can fill the editable form, on
Review draft. The person must then explicitly save through the existing note,
skill or rule API. Existing validators, role checks, skill evaluation/publication
gates and note proposals remain. Rule review describes matching scope before
save. Generated content is unverified, and may need correction or evaluation.

Tests cover all three AI review/edit/save paths, no automatic knowledge writes,
personal scope, member permissions, cancellation, malformed replies, failed-turn
partial output and stream disposal. Fixture-controlled external HTTP/SSE seams
were used. Existing React key, jsdom canvas and Vite chunk-size warnings remain.
No Rust, schema, runtime configuration, model routing or credentials changed.
Full Rust/native guest suites were not rerun for this frontend-only change.

The qualified console was deployed on 2026-10-27 at the unchanged address
`https://arnauds-macbook-air.tailef449a.ts.net:8445`. Source is pinned to
`168c9e53fddc23ed44d1d4e80a095c2aa2d0800d`; this does not claim deployment of
subsequent concurrent native-source commits. All 366 console files matched the
manifest. The atomic directory exchange retained the old console and two old
fingerprinted assets. Control remained PID 1556 with its retained binary and
configuration hashes unchanged. Health, readiness and all checked client routes
returned 200. The exact receipt is in `deployment.json`.

Authenticated production-browser checks passed folding all three navigation
groups, retaining folds after reload, closing/reopening the sidebar with keyboard
focus restoration, retaining the closed sidebar after reload, toggling empty
board columns, and opening the Skills guidance and manual Rules controls.
The production task screenshot is retained in this chat's visualization directory.
No knowledge or approval policy was saved. Real-model drafting has not been
attempted: the workspace account remains quarantined after the helper timeout
described below.

Browser checks on labeled local fixtures passed section folding/reload retention,
desktop close/reopen, phone drawer focus return and a 375px layout with no
horizontal overflow. A simulated completed reply opened and focused the editable
note without saving it. This is browser presentation evidence, not a live-model
quality result. Final focus/copy changes again passed all 453 tests and TypeScript.


The existing Lima VM recovered on a separately checked APFS root copy. The
original root remains at
`/Volumes/HearthVM/lima/hearth/disk.before-boot-timeouts-20261027`; it was never
repaired. Only the root copy's three fstab device waits changed to 600 seconds.
Normal filesystem checks and the retained Control hash passed. A forced full
read-only scan was cancelled (exit 130), so no full-scan pass is claimed. The
alternate TCP SSH transport remains selected. Cold startup took longer than
15 minutes; the Mac autostart script now allows 45 minutes, passed `bash -n`,
and retains its previous version. No additional reboot was triggered. Recovery
ownership was coordinated after another chat interrupted the initial boot.

PostgreSQL is mounted from UUID `810e4b0b-a847-4ec2-ab5b-5fc844b554f7`, at
`/srv/hearth-postgres-ssd`, with actual data directory
`/srv/hearth-postgres-ssd/18/main`. The database retained 62 migrations and 8
threads before the workspace reconciliation. Both audit chains passed against
saved anchor `177:6a7566fd6091be2fe0debc02294b1f9dab4b6e354baab03c3b49e827e3b65be1`.
The PostgreSQL disk was not repaired or restored.

The workspace's stale running state was reconciled through the normal UI after
confirming there was no Firecracker process. Restart failed; the existing ZFS
pool `hearth` (ID `10227700296363574362`) is not imported and reports damaged
metadata. Its file is `/var/lib/hearth-pool.img`. A no-write assessment with
`zpool import -f -F -n -N -d /var/lib/hearth-pool.img hearth` returned exit 1
and reported a recoverable state at **2026-10-27 01:41:42 UTC**, requiring about
**62 seconds of discarded filesystem transactions**. The guest timezone was
confirmed as UTC. The user authorized recovery; the rewind/import completed with exit 0 on the
copied root. ZFS reported the pool ONLINE with no known data errors and both
workspace volumes present. This is pool-status evidence, not a complete file
integrity check. PostgreSQL is separate. A later account reprovision attempt
found a same-boot incomplete filesystem-helper ownership marker. Its marker
and scratch were privately backed up off-VM, the pool was synced, no active
or waiting threads and no Firecracker guests were found, and the VM was
gracefully stopped for the required reboot. That boot and the documented
reconciliation completed after boot ID changed, with the failed helper scratch
retained. Pool, PostgreSQL, Control health and readiness passed. The owner
reprovision request then timed out waiting 180 seconds for the host; Hearth
recorded `reconciliation_required`. The associated isolated helper eventually
showed `Result=timeout` after its 120-second limit, with 34.4 ms CPU and 16 MiB
peak memory; no helper or Firecracker process remained, and its new same-boot
ownership marker and scratch were preserved privately off-VM. The pool and
filesystems were synced, no active/waiting threads existed, and a second
graceful reboot completed. The pool is healthy, the expected PostgreSQL disk
is mounted, and Control, Dex and PostgreSQL are active. A bounded read-only warmup verified the kernel and initrd, imported the
installed guestfs binding, read 1,637,761,024 allocated appliance bytes, and
checked QEMU without launching a guest. The second marker reconciliation passed
after boot ID changed. One controlled owner reprovision retry then failed with
`filesystem command retained output descriptors`; its isolated unit also
reported `Result=timeout`, 508,788,736 bytes peak memory and 7,076,524,000 ns
CPU. No live-model call has been made. The latest marker and scratch were
privately backed up, no helper cgroup or Firecracker guest remained, the pool
was synced. A third graceful reboot and the documented helper reconciliation
then passed: the global marker was cleared, and the failed scratch was retained.
After that boot the pool reported healthy, the expected PostgreSQL UUID and
data directory were present with 62 migrations and 8 threads, and Control
health and readiness returned 200. The workspace stays stopped and quarantined;
no further retry is planned without a qualified fix for the helper timeout.
The exact assessment and browser evidence is in `recovery-evidence.json`.

The final checks found no global filesystem-helper marker, a healthy pool,
workspace state `stopped` with `reprovision_required=true`, the deployed console
index hash `2382c2c51883dadf59b7973d13e06e2194302a5fc2ee866681730b9b190c12c6`,
and health/readiness 200. The configured service-user audit verification passed
both chains against the saved anchor: 185 audit rows, 8 threads and 86 events.
An earlier root-run audit probe exited 1; a bounded repeat reported an internal
database-pool error. The configured service-user retry passed both chains and is
the valid verification. The previous 62-second rewind
may have discarded workspace writes from that interval; the original VM root
is retained on the same external volume. Pool status alone does not prove all
workspace file contents.
