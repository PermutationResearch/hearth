# Journal-bound app ingest

`hearth app new <name> --team <slug> --thread <uuid>` registers an app against
an existing thread and issues a single ingest token. The caller must be a team
owner and able to view that thread. The token is returned once and expires
24 hours after issuance. It is a credential: keep it on the trusted host and
do not put it in a guest or a repository.

Send a JSON value (up to 32 KiB serialized) to
`POST /api/v1/apps/<app-id>/ingest` with the app token as a Bearer credential.
The control plane verifies the token, its app and route, expiry and revocation,
then appends an `app.ingest` event to the bound thread. The response identifies
that thread and event sequence. Requests that include their own bearer token
in the JSON body are rejected. The event is attributed to the system; the
bearer alone does not establish that a human performed the action.

An authorized team owner with thread access can revoke the grant with
`POST /api/v1/apps/<app-id>/revoke`, using their normal session credential.
The grant cannot be renewed in this slice. No app database, scaffold,
deployment, host-to-guest credential bridge, or owner suggestions are created.
