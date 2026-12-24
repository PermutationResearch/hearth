# PACT personal-agent gateway

Hearth acts as the personal agent in [PACT 1.0](https://github.com/openpactprotocol/openpactprotocol/blob/main/docs/spec.md), talking to external Brands. It publishes a PA JWKS, signs person-bound ES256 JWTs, runs OAuth device consent, and relays A2A 1.0 messages. It does not host a Brand authorization server.

## Enable

Migrate with the existing administrative migration command first. Versions 0058 and 0059 add the Brand registry and encrypted consent state after fleet/commerce migrations 0052–0057. Existing installations stay disabled unless configured:

```toml
[pact]
issuer = "https://hearth.example.com"
```

The issuer must exactly equal `public_url`'s origin, without a trailing slash. Register this issuer and `https://hearth.example.com/.well-known/jwks.json` with Providers according to their registration policy. Copy each Provider's assigned audience verbatim; do not derive it from the card URL.

Provision a PKCS#8 P-256 key at `<state_dir>/pact_es256.pem` beside `control_ed25519`. For example, as the installation owner, with an existing protected state directory:

```sh
umask 077
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out /var/lib/hearth-control/pact_es256.pem
chmod 600 /var/lib/hearth-control/pact_es256.pem
```

Startup refuses symlinks, wrong ownership, writable parent directories, wrong private-key mode, or malformed keys. No key is created implicitly. Back up this key with Postgres: authenticated credential encryption derives from its canonical scalar. Replacing the key requires users to reconnect their Brands; restoring the old database without its key cannot restore credentials. Public JWKS contains only the derived public point and stable key id.

## HTTP client surface

All `/api/v1/pact` routes use existing Hearth sessions and browser Origin/CSRF protection. Device flows require a signed-in person. Brand registration requires an instance admin. Missing configuration gives 404. The JWKS route is public.

| Method | Path | Body / result |
| --- | --- | --- |
| GET | `/.well-known/jwks.json` | Installation public keys |
| GET | `/api/v1/pact/brands` | Enabled operator-curated cards |
| POST | `/api/v1/pact/brands` | `{ "card_url": "https://provider.example/a2a/brand/.well-known/agent-card.json", "audience": "provider-assigned-value" }` |
| POST | `/api/v1/pact/brands/{brand}/device-code` | `{ "scopes": ["orders:read"] }`; returns consent id, user code, login link and timing |
| GET | `/api/v1/pact/device-codes` | Current person's consent states and approved scopes |
| POST | `/api/v1/pact/device-codes/{id}/poll` | One awaited token poll; 409 before `next_poll_at` |
| POST | `/api/v1/pact/device-codes/{id}/refresh` | Explicit refresh; retains a refresh token if the Provider does not rotate it |
| DELETE | `/api/v1/pact/device-codes/{id}` | Forget local credentials; use Brand settings for Provider-side revocation |
| POST | `/api/v1/pact/brands/{brand}/message:send` | Standard A2A `SendMessageRequest`, plus optional `delegation_id` for a consent owned by this person and Brand |

Card and OAuth endpoints are pinned when an admin registers the card. Register the final card URL: this client refuses HTTP redirects to keep credentials on the selected endpoint. HTTPS is required; loopback HTTP endpoints are accepted only with a loopback HTTP issuer for development.

Show `authorization.verification_uri_complete` to the person, or the base verification URI and user code when the complete link is omitted. Open the Brand's login directly. Do not embed, proxy, or observe it. The service returns no raw device, access, or refresh tokens. Device and delegation credentials are AES-GCM encrypted and bound to person and Brand in storage; audit records contain ids only.

Respect `next_poll_at` and `interval_secs`. `authorization_pending` keeps the flow pending; `slow_down` adds five seconds to subsequent polls. Transport failures also increase the interval. Terminal OAuth errors clear pending credentials. Approved scopes may be narrower than requested and are returned as `granted_scopes`; the client refuses token responses that expand those scopes. Refresh is explicit and cannot expand the previous grant. On expired delegation, refresh or repeat consent.

Messages preserve the caller's `messageId`, `contextId`, configuration, and metadata. The Provider owns context isolation, idempotency, account authority, revocation and step-up tasks. Hearth supplies a fresh PA JWT with stable opaque person UUID `sub`, the assigned audience and a 120-second lifetime. A delegation is sent only when explicitly selected; an invalid or expired selection fails rather than silently sending without it. Responses preserve the Provider's HTTP status, A2A error/Task/receipt body, content type, authentication challenge and Retry-After header. Receipt metadata is relayed; this client does not independently verify or archive receipts.

## Verify on Linux

Use an isolated source snapshot in fcnest rather than the shared sync wrapper. When sharing a Cargo target directory across snapshots, refresh the isolated workspace input timestamps before compiling: a tar that preserves older times can reuse artifacts built from another checkout's different content. This was reproduced with the dirty OptChat/native pair during gateway qualification. Do not patch unrelated source to satisfy a stale artifact.

Run the repository's checks on changed files, then:

```sh
cargo test -p hearth-pact
cargo check -p hearth-control
cargo test -p hearth-control --lib pact::
cargo test -p hearth-control --test it_providers pact_gateway:: -- --test-threads=1
```

The HTTP tests use real throwaway PostgreSQL databases and an awaitable local Provider fixture; they do not call live Brand accounts. `HEARTH_TEST_DATABASE_URL` must permit database creation. `HEARTH_TEST_DATABASE_ROLE=hearth_app` exercises restricted serving access.
