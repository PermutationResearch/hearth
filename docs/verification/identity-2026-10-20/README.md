# A16 and A17: issuer identity and email lookup (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04, Postgres 16), release profile with
`hearth-control.opt-level=0`. Loopback HTTP provider signing with the test key;
no real identity provider.

## A16: issuer compared verbatim

- `tests/oidc_issuer.rs` runs a provider whose discovery and tokens state
  `http://127.0.0.1:<port>/`.
- RED on the original: a correctly issued token from that issuer was rejected,
  and a configured issuer differing only by the slash was not reported at discovery.
- Fix (`oidc.rs`): the configured issuer is kept verbatim for discovery and ID
  token checks (OpenID Connect Discovery §4.3); only the discovery URL drops a
  trailing slash. Users stay stored under the issuer without a trailing slash, as
  every existing row is, so no identity migration is needed (`auth.rs` documents
  this).
- GREEN: `oidc_issuer` 3, `oidc_verify` 9, `p0_auth` 4, `service` 13.

## A17: authorize before resolving an email

- `tests/email_lookup.rs`: a plain member (no member management, no sharing)
  calls add member, change role, remove member, grant and revoke with a
  registered and an unregistered address.
- RED on the original: 403 for the registered address and 404 "they must sign
  in once first" for the unregistered one.
- Fix: `Control::user_by_email_for` checks `ManageMembers` (team) or `Share`
  (machine) first; the five handlers use it. People with the right still hear
  that an address is unknown.
- GREEN: `email_lookup` 2, plus `service`, `p0_auth` and `membership_races`.
