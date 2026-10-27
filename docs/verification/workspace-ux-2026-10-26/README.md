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
attempted: the workspace remains unavailable pending the separate storage
recovery described below.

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
confirmed as UTC. No actual rewind was applied. User approval was requested
before any such data-discarding operation; PostgreSQL is separate. The exact
recovery and browser evidence is in `recovery-evidence.json`.
