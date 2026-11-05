# Fleet improvement reporting

Registering a repository creates a team-owned label and default ref. It does not by itself attribute any thread or prove a remote repository identity. A team administrator can associate a worker thread only after Hearth has published its Fleet integration and verified the persisted attempt, proposal, candidate, and artifact receipt. The first association binds the label to that Fleet run's configured canonical machine, local repository path, and target ref; later associations must match. Ordinary or unpublished threads remain unattributed. This verifies Hearth's Fleet binding to a configured checkout, not the identity of an upstream remote or the behavior of a malicious guest.

Once at least seven days have elapsed since a verified publication, an authorized team administrator with access to the worker and coordinator can request an observation:

```
POST /api/v1/teams/{team}/improvement/integrations/{integration}/keep-rate
```

The request does not accept a commit, repository path, ref, or timestamp. Hearth derives them from the published Fleet records and rechecks the current Fleet project policy. A fixed helper runs through the coordinator's person-bound home-machine connection and observes the configured target ref. A successful result is appended to the worker journal with its source and idempotency key in one transaction; a repeated request returns the recorded result. The event records the database-clock start and completion bounds, so an observation made later than seven days is not presented as having happened exactly on day seven.

## Automatic observations

A team administrator can also have Hearth make these observations automatically for one repository:

```
PUT /api/v1/teams/{team}/repos/{repo}/keep-rate-schedule   {"enabled": true}
GET /api/v1/teams/{team}/repos/{repo}/keep-rate-schedule
```

A schedule is a standing request with the same shape as a routine. Whoever enables or disables it becomes the person it runs as. Every five minutes the control plane takes the oldest eligible integration of each enabled schedule and calls the same observation as that person. It rechecks the person's current team role, machine grant and thread access, and the Fleet project policy, under the worker's lock. A schedule grants nothing the person could not request by hand.

- **Refused** (denied or not found): the attempt settles as `skipped_access`. The schedule pauses with an audit record, because a refusal would recur every time. It stays paused until an administrator enables it again. The schedule shows a generic pause reason. The refusal's own text stays on the attempt.
- **Stopped while running:** a claim commits before the helper runs remotely, so a person can disable or reassign the schedule while an observation is in flight. The measurement's transaction rechecks, under a share lock, that the schedule is still enabled and runs as the same person. If not, the result is discarded and the attempt settles as `stopped`. A stopped attempt does not pause the schedule, delay the next attempt or count toward the bounds, and a reassigned schedule's next attempt runs as the new person. The helper itself is a read-only Git observation on the home machine and may already have run. A disable that commits after the measurement only prevents later claims.
- **Stopped and re-enabled by the same person while running:** the recheck compares the schedule's state when the measurement commits, not its history. If the same person disables and re-enables it before then, the schedule looks unchanged and the measurement is recorded. That person had authorized the schedule again by commit time, so no authority widens, and the measurement is the same read-only observation.
  - A generation number, bumped by every `PUT` and carried from claim to commit, would discard such a result as well. It costs a column, a bump on every change and a repeated measurement after any toggle.
  - It is not implemented. This is a known, accepted edge.
- **Unavailable** (missing history, an unsupported mapping, an unreachable home machine): the attempt is retried at least a day later, for up to seven attempts in all.
- **Failed or uncertain:** retried within the same bounds.
- **Interrupted:** an attempt left open by a stopped sweep settles as `uncertain` after ten minutes and counts toward the bounds.

A successful observation is the worker journal event above, so a manual request and the sweep never record two measurements for one integration.

The GET is an administrator read. Being a team administrator does not grant thread access, which is per machine. So the GET lists only the 20 latest attempts whose worker runs on a machine the reader holds a viewer, editor or owner grant for, and reports how many others were left out (`attempts_not_shown`), without their integrations or error text.

The schedule tables are provisional migration 0087. The candidate order is 0085 improvement signals, 0086 app ingest, 0087 keep-rate schedules. The shared checkout's uncommitted `0085_model_first_delta` collides with 0085. An earlier proposal moved it to 0087, which now collides with the schedules. Its owner must reconcile both before any integration.

The count is a descriptive Git proxy: eligible lines are attributable to the verified single-parent proposal, and retained lines are those still attributable on the observed ref, including recognized renames. Lines deleted by the proposal are excluded from the denominator; eligible lines deleted afterward count as not kept. Binary files, common generated/vendor directories, and lockfiles are excluded. The built-in exclusion list is not exhaustive for every project. Missing history, unsupported multi-commit or squash mappings, an inaccessible home machine, and other ambiguous evidence produce an unavailable result rather than a fabricated zero. The weekly report only includes threads on machines visible to its reader.
