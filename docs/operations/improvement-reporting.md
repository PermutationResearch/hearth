# Fleet improvement reporting

Registering a repository creates a team-owned label and default ref. It does not by itself attribute any thread or prove a remote repository identity. A team administrator can associate a worker thread only after Hearth has published its Fleet integration and verified the persisted attempt, proposal, candidate, and artifact receipt. The first association binds the label to that Fleet run's configured canonical machine, local repository path, and target ref; later associations must match. Ordinary or unpublished threads remain unattributed. This verifies Hearth's Fleet binding to a configured checkout, not the identity of an upstream remote or the behavior of a malicious guest.

Once at least seven days have elapsed since a verified publication, an authorized team administrator with access to the worker and coordinator can request an observation:

```
POST /api/v1/teams/{team}/improvement/integrations/{integration}/keep-rate
```

The request does not accept a commit, repository path, ref, or timestamp. Hearth derives them from the published Fleet records and rechecks the current Fleet project policy. A fixed helper runs through the coordinator's person-bound home-machine connection and observes the configured target ref. A successful result is appended to the worker journal with its source and idempotency key in one transaction; a repeated request returns the recorded result. The event records the database-clock start and completion bounds, so an observation made later than seven days is not presented as having happened exactly on day seven. The endpoint is on-demand; no automatic seven-day scheduler is included.

The count is a descriptive Git proxy: eligible lines are attributable to the verified single-parent proposal, and retained lines are those still attributable on the observed ref, including recognized renames. Lines deleted by the proposal are excluded from the denominator; eligible lines deleted afterward count as not kept. Binary files, common generated/vendor directories, and lockfiles are excluded. The built-in exclusion list is not exhaustive for every project. Missing history, unsupported multi-commit or squash mappings, an inaccessible home machine, and other ambiguous evidence produce an unavailable result rather than a fabricated zero. The weekly report only includes threads on machines visible to its reader.
