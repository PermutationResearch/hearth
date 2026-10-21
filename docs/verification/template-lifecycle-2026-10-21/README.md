# Template lifecycle, console templates, and successor budgets (2026-10-21)

**Asked:** "do what's left". The other session working in this tree agreed
a split of the remaining work that needs no builder and no physical host.
This batch is my share:

1. the template follow-ups from
   [image-templates](../image-templates-2026-10-21/README.md);
2. the budget gap that
   [thread-properties](../thread-properties-2026-10-21/README.md) found;
3. operations docs for C14.

## 1. Template lifecycle

**Retiring.** `DELETE /api/v1/teams/{team}/templates/{template}`, by an
instance admin:

- no machine is created from the template again;
- machines already made from it keep their disks;
- the host keeps the image, which stays private, so nobody can use it by
  name;
- its artifact can be given to a team again.

**Dropping one host.**
`DELETE /api/v1/teams/{team}/templates/{template}/hosts/{host}`, by an
instance admin, takes the template off one host.

**Host checks.** A host check now takes off a template any receipt whose
image the host no longer holds, by name and artifact. The host's answer is
the truth. Every drop is audited as `image.template` with a `dropped`
reason, and the check returns them as `dropped_templates`.

**Ready nowhere.** A template that exists but is ready on no host now
answers 409, "not ready on any host", rather than 404 "no template".

**Console.** The create dialog lists the team's templates that are ready
somewhere, beside the images, and sends `{"template": name}` for one. If
the templates cannot be listed (403), it still offers the images.

## 2. A successor's first call reserves its predecessor's prompt

Admission reserves the prompt the thread's last call reported
(`likely_prompt`, `threads/run.rs`). Before this change, a thread's first
call reserved nothing, and that included a successor. Yet a successor starts
from a copy of its predecessor's memory, so its first prompt is about as
large as its predecessor's last.

**Now** the reservation walks up the predecessor chain to the nearest call.
Each prompt is read the way the model that made the call reports it: an
Anthropic prompt reports its cached tokens apart from the rest, and a
predecessor's model may be another provider's. The function no longer takes
the model.

**The budget property's reference model** (`tests/thread_properties.rs`)
reserves the same way, and so does its database-only bound.

## 3. Operations docs (C14)

- [Upgrading and rolling back](../../operations/upgrade-and-rollback.md):
  - what the binaries enforce (forward-only schema, no rolling upgrade
    across versions, hearth-host without a daemon);
  - the upgrade steps;
  - rolling back before and after a migration;
  - two hearth-host downgrade hazards this work added: private images, and
    interrupted imports.
- [Monitoring and alerts](../../operations/monitoring.md), and the rules in
  `deploy/monitoring/hearth-alerts.yml`. The format, the scrape
  `authorization` block and `promtool check rules` were checked against the
  Prometheus documentation. The rules were not loaded into a Prometheus:
  `promtool` is not installed here. The YAML passes the repository's
  `check-yaml` hook.

## Results (aarch64 `fcnest`, `--release --locked --offline -j2`)

All of these ran on HEAD (`d09b0db`) plus this batch, and nothing else.

| Run | Result |
|---|---|
| `-p hearth-control` | 87 suites: 451 passed, 0 failed, 5 ignored |
| `-p hearth-control`, `HEARTH_TEST_DATABASE_ROLE=hearth_app` | 87 suites: 451 passed, 0 failed, 5 ignored |
| console `npm run typecheck` | clean |
| console `npm test` (vitest) | 27 files: 206 passed |

There were no compiler warnings.

**New tests:**

- `image_templates.rs`, two tests:
  - a retired template makes no new machines and leaves the old ones;
  - a template comes off a host dropped by an admin, or no longer holding
    it.
- `web/console/tests/create-machine.test.tsx`, two tests:
  - templates are offered beside images, and a machine is created from one
    by name;
  - images are still offered when templates cannot be listed.
- `format.test.ts`, one test: a template is sent in place of an image.
- `thread_properties.rs`'s budget property and its reference model, updated
  as above.

### Red proofs (`mutants.py`, `run_console_mutants.py`, `mutants.json`): 6/6 red

Logs are in `mutant-logs/`. With these mutants applied:

| Mutant | What broke |
|---|---|
| members retire templates | a member retired one (204, not 403) |
| images gone from the host kept | the check dropped nothing; the template stayed on h1 |
| ready nowhere, unsaid | the create got placement's 409 for an empty image name, not "not ready on any host" |
| a successor reserves nothing | see below |
| console: a template sent as an image | 2 console tests failed |
| console: unready templates offered | 1 console test failed |

**The successor-budget counterexample, shrunk:**

1. A budget of 92 is raised to 1121.
2. The first thread's call reports 95 in and 205 out, so 300 are used.
3. A successor makes two calls (83+294, then 271+79), so 1027 are used.
4. A second successor's first call would reserve its predecessor's last
   prompt, 271. 1027 + 271 passes 1121, so the model refuses it. With the
   mutant, the runner reserves 0 and makes the call.

**One expectation was corrected.** The "ready nowhere" mutant failed at the
intended assertion, but that assertion prints the response body, not the
phrase the runner looked for. The expected text is now that body, and the
mutant was rerun.

**The first Rust mutant run did not count.** Its sync picked up another
session's uncompiled work, so the build failed. That session took the work
out of the tree, and all four Rust mutants were rerun.

## Not covered

- **Templates cannot be renamed.** Nobody is told when a check drops one;
  the drops are in the audit log and in the check's answer.
- **The console has no template administration** (give, add host, retire).
  Those are instance-admin API calls.
- **The operations docs were not tried on an installation**, and the alert
  rules were not loaded into a Prometheus.
- **Real hosts.** Everything ran against the in-process host (`FakeSys`).
