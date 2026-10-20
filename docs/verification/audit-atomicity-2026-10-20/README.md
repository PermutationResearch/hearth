# Changes commit with their audit rows (2026-10-20)

Defect 4 of the [conformance review](../../reviews/architecture-conformance-2026-10-20.md):
audit rows for database-only changes were written after the change committed,
on a separate connection, so a failed audit insert left an unaudited change
(and the caller got an error for a change that had happened).

## Fix

`Control::audit_in` writes the audit row on the change's own transaction. Used
by `create_team`, `add_member`, role change and removal (`change_membership`),
`configure_machine`, `grant`, `revoke` and certificate issuance (the record and
its audit row; a refused audit drops the signed certificate). Changes that call
a host (create, start, stop, resize, clone, delete, wake) still audit after the
host replies, since the host's effect cannot be rolled back.

## Results (aarch64 `fcnest`, Postgres 16)

`tests/audit_atomicity.rs` refuses the audit insert for one action at a time
(a trigger, as `people_accounts.rs` already does for sudo) and checks the change
did not happen, then that it does once the audit works.

- RED on the original code: the grant answered with an error but was stored
  (`left: "editor"`, `right: "viewer"`).
- A mutant that commits the certificate record before its audit failed at
  "a certificate was recorded unaudited".
- GREEN: `audit_atomicity` 1, `service` 13, `ssh_certs` 6, `people_accounts` 10,
  `membership_races` 2, `email_lookup` 2, `p0_access` 7, `tunnel` 7.
