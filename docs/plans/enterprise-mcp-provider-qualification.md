# Hearth enterprise MCP provider qualification

Status: **not qualified**. A disposable Janssen instance was tested on
2026-11-04. Both exchanges succeeded, but the observed access token did not
meet the resource-audience qualification gate in this configuration.

## AuthPlane resource authorization server — 2026-11-05

AuthPlane v0.2.3 was tested as a resource authorization server in a disposable
ARM64 Linux network namespace with only loopback. The release archive SHA-256
was `5e33791cc306aa441c1cf5e7b4c76602c6d6ecc3a32b275cbeaaa0c20b7f3d7c`;
the extracted binary was `fc4dc645f3db70cd0b4c3b0b40649fa033cdfafb5d1222533b4092b657366179`.
A synthetic HTTPS IdP used a test-only CA and generated signing keys. The public
address `8.8.8.8` was assigned only to the namespace's loopback; the namespace
had no external interface. The test fixture rejects a normal network namespace.
No assertions, access tokens, keys or credentials are retained in the log.
The reproducible probe and secret-free result are
`experiments/enterprise-mcp/authplane_probe.py` and
`experiments/enterprise-mcp/verification/authplane-0.2.3-local.log`.

A signed ID-JAG yielded a five-minute access token whose verified issuer,
audience, federated subject and scope were checked. A local MCP-style JSON-RPC
resource accepted initialize and a scoped call, and rejected an independently
issued token for a different audience. Hearth's explicitly selected AuthPlane
verifier validated the live signed token and recovered the pinned IdP subject;
the same fixture failed when that profile was removed and passed after it was
restored. The provider rejected a mismatched
resource, disallowed resource or scope, wrong audience, expired assertion,
unknown issuer, invalid signature and unmapped subject. Reuse of the same
assertion was refused by a second AuthPlane process and after a restart. Both
processes shared one local SQLite database and signing-key directory; this is
not a multi-host or PostgreSQL production-topology test. Explicit JWKS refresh
accepted a rotated IdP key and rejected the retired key.

**Offboarding gate remains unresolved.** Deleting the test subject mapping
stopped new exchanges, but introspection still reported the previously issued
token active. Explicitly revoking that token made introspection report it
inactive; a resource that validated the JWT offline still accepted it until
expiry, with 296 seconds remaining in this run. An actual enterprise IdP's
user-disable policy, propagation, production resource-server enforcement,
JWKS rotation without manual refresh and multi-node database behavior have not
been qualified. The IdP and resource here are fixtures; this is not an actual
Hearth gateway exchange or a production MCP server. AuthPlane's signed token
used the federated `{idp issuer}:{idp subject}` as `sub` and `act.sub` for
issuer provenance. Hearth's separate, unwired AuthPlane profile checks the
pinned provenance and requires that exact federated subject form; it rejects
AuthPlane local-user mappings until a separate mapping policy exists. This is
not account linking or an active authorization route. Keep enterprise MCP off.

To reproduce, place the checksum-verified `authserver` v0.2.3 ARM64 binary at
`$HOME/hearth-authplane-qualification/authserver` in a disposable Linux VM
with Python `cryptography`. Build Hearth's `enterprise-mcp` library test binary
with the `synthetic-provider,enterprise-mcp` features, then copy the probe to
that directory and run it in a fresh network namespace. The example below uses
the test binary path from this run; set it to the binary Cargo reports for the
current build. For the test VM's `cno` account, the invocation is:

```sh
sudo unshare --net bash -c 'set -e; ip link set lo up; ip addr add 8.8.8.8/32 dev lo; test "$(ip -o link show | wc -l)" -eq 1; exec runuser -u cno -- env HOME=/home/cno.guest PATH=/usr/bin:/bin HEARTH_QUALIFICATION_NETNS=1 HEARTH_AUTHPLANE_TEST_BIN=/home/cno.guest/hearth-script-debug-target-20261105/debug/deps/hearth_control-52234c85c6b428b2 /usr/bin/python3 /home/cno.guest/hearth-authplane-qualification/probe.py'
```

The probe creates a temporary private fixture directory and removes it after
joining both provider processes and both local HTTP servers. It must not be
pointed at real IdP credentials or a shared database.

## Cross-issuer resource-server experiment — 2026-11-04

Janssen AIO 2.5.0-1 was used as the test IdP and FastMCP 4.0.0 as a distinct
resource authorization server and MCP server, with both running only in the
isolated VM. FastMCP listened at `http://127.0.0.1:8008`; loopback HTTP is a
test arrangement, not a production transport. Its issuer was
`http://127.0.0.1:8008/` and its MCP resource was
`http://127.0.0.1:8008/mcp`. Its explicitly configured trusted issuer was
`https://jans.hearth.test`. For strict TLS verification, a test CA certificate
with key usage was reissued from the disposable Janssen CA key and used only
inside the test VM. `openssl verify` and Python's strict TLS client accepted
the server certificate.

The test client was registered with Janssen. FastMCP's upstream-client
compatibility path synthesized a matching public client for the token
endpoint. This is not evidence of production client enrollment. The IdP login
still used PKCE and confidential client authentication. The test fixture and
probe were run from `/home/cno.guest/qualification-jans/` and are also saved
in the Hearth verification directory.

Observed over HTTP through the real provider processes:

- FastMCP metadata advertised the ID-JAG grant profile; Janssen issued an
  ID-JAG for the FastMCP issuer and resource.
- FastMCP accepted the ID-JAG and issued a token whose decoded audience was the
  MCP resource and whose subject matched the signed-in test identity. The
  authenticated MCP `initialize` and `tools/call` returned HTTP 200 and the
  fixture result. This successful call exercised FastMCP's token verification.
- Replaying that ID-JAG, presenting a grant for a different resource, presenting
  one for a different authorization-server audience, and tampering with the
  signature each returned HTTP 401. An unauthenticated MCP call returned 401.
- When the client requested a scope absent from the signed grant, FastMCP
  returned a token without that scope; the request itself returned HTTP 200.
- This is a single-process fixture, not production qualification. Denied-user
  policy, IdP offboarding, key rotation, expired assertion, broader scope policies,
  resource policy changes, multi-process replay/revocation, restart, and
  independently operated enterprise IdP interoperability were not tested.
  FastMCP's published documentation labels identity assertion beta and states
  that replay and token revocation tracking are per-process.

Another Janssen configuration was tested: `access_token_as_jwt: true` with
`additional_audience` set to the MCP resource. Its JWT signature verified and
the intended resource appeared in `aud`. However, an ID-JAG for a *different*
resource was accepted on an exchange requesting the original resource, and
the resulting token again named the original resource. The negative test
therefore failed; static additional audience does not establish the required
grant-to-resource binding. Source inspection of release tag v2.5.0,
commit `fa0b797d777d05745158deb19ec37a21830ba4d5`, also found that
`IdJagValidatorService.verifySignature` uses local signing keys and describes
cross-instance JWKS fetching as future work. The tested Janssen default issued
ID-JAGs for arbitrary test resources, so no enterprise policy enforcement is
established. Do not deploy this configuration as the resource AS.

Next gate: demonstrate a configured IdP denies a prohibited employee/resource
and measure offboarding, then qualify FastMCP's production topology and its
key-rotation, expiry, policy and replay boundaries before enabling it in
Hearth. No Hearth runtime authorization path has been added or enabled.

## Disposable provider result — 2026-11-04

The `hearth-janssen` Lima VM uses 8 GiB RAM and a 60 GiB virtual disk on the
80 GiB APFS sparse bundle
`/Volumes/LaCie/HearthJanssenQualification-20261103.sparsebundle`, mounted at
`/Volumes/HearthJanssenTest`. Its Lima home is
`/Volumes/HearthJanssenTest/lima`. The VM has no host-directory mounts; Lima
plain mode disables dynamic forwarding. The test deployment uses a local-only
hostname and demo credentials. It is **not** a production deployment.

Janssen AIO image: `ghcr.io/janssenproject/jans/all-in-one:2.5.0-1`, arm64,
digest `sha256:c9ff004db6d4368d948dbfac002bb8ecf8c8ee7eb9ea11d88b8525107464f4c5`.
The instance was healthy and discovery advertised both ID-JAG issuance and
the ID-JAG grant profile. PostgreSQL's initial startup timed out on the slow
disk before creating the `jans` database; it was restarted and the missing
database was created with the configured owner. Vault's first initialization
attempt timed out; restarting its disposable container initialized and
unsealed it. Janssen was restarted after Vault's role files were populated.

The probe is retained at
`/home/cno.guest/qualification-jans/discovery-probe.py` inside the VM. It
uses the instance's demo test user and CA, registers a disposable confidential
client, and keeps credentials and tokens inside the VM. Python 3.14 rejects
the demo CA under strict X.509 validation because it lacks a key-usage
extension; the test-only adapter clears that strict flag while retaining chain
and hostname verification. This is not a production trust configuration.
The retained probe's SHA-256 is
`1280222510e28dc0e81902ec985acc14bf8f2af305a06f7edacf8b74f4720954`.
The variant `/home/cno.guest/qualification-jans/discovery-probe-resource.py`
also supplies the resource on the JWT bearer request; its SHA-256 is
`ab42281c9a2dae42ce6b2817a17a5f754f388a9a7445609c0421c406ccdda356`.

Observed through a single provider instance acting in both roles:

- PKCE was required. OIDC authorization code exchange returned an ID token.
- IdP token exchange returned an ID-JAG. Its decoded, unverified claims had
  the expected issuer, authorization-server audience, and requested MCP
  resource. The resource authorization server then accepted the ID-JAG.
- The resulting bearer access token was opaque, had a 300-second reported
  lifetime, and introspected as active. Its `aud` was the OAuth client ID,
  not the requested MCP resource; introspection exposed no `resource` field.
  This does not prove all Janssen configurations are incapable of binding a
  resource, but it does not establish the required resource-audience binding.
  Including the resource parameter in the JWT bearer request did not change
  the observed access-token audience or expose a resource claim.
- An ID-JAG requested for a different authorization-server audience was
  issued but rejected at the resource authorization server with HTTP 400.

**Gate failed / unresolved:** do not enable enterprise MCP on this evidence.
Investigate whether a supported Janssen resource-server configuration can
make the access token audience equal the resource named in the ID-JAG, then
repeat the test with a real MCP resource that validates the audience. The
denied-user policy test, separate IdP/resource-AS issuer test, resource-server
wrong-resource refusal, key rotation, and offboarding-window measurements
have not run. No Hearth runtime code was changed.

## Candidate

Janssen Authorization Server is a candidate for both the enterprise IdP and
resource authorization server roles. Its published Cross-App Access guide says
it implements identity-assertion authorization grant draft 04, with both roles
behind the `identity_assertion_authz_grant` feature flag. It documents OIDC ID
tokens as exchange inputs, ID-JAG issuance, and JWT bearer exchange.

Source: https://docs.jans.io/stable/janssen-server/auth-server/endpoints/identity-assertion-authz-grant/

The guide says an empty `idJagTrustedIdpIssuers` map accepts any issuer. A
qualification instance must configure an explicit trusted issuer. The guide
also does not establish that the MCP resource identifier is carried through
the ID-JAG and bound to the resulting token. That must be demonstrated before
this candidate can be selected. Match exact release and draft revisions to the
MCP extension in effect for the intended deployment.

## Evidence observed

- Hearth checkout: `/Users/cno/hearth`, HEAD
  `96164af90ef3d8604bc3520803d97caed405afa5`, with substantial unrelated
  working-tree edits. No checkout files were edited.
- Hearth's `crates/hearth-control/src/oidc.rs` verifies an ID token and returns
  an identity; it does not establish a retained exchangeable assertion.
- Hearth's `docs/ARCHITECTURE.md` defines the existing MCP authority, guest
  credential, journal, lease, budget, and uncertain-call boundaries.
- On 2026-11-03 `fcnest` was started at the user's request. Inside it,
  `free -h` reported 3.8 GiB RAM, no swap, and 3.5 GiB available; no Docker,
  Podman, nerdctl, or Java executable was present. A GitHub HTTPS request
  succeeded. The VM reports 55 GiB filesystem free, but its sparse disk is
  backed by the Mac's data volume, which reported only 3.4 GiB available.
- Janssen's current Docker all-in-one quick start specifies 8 GB RAM and 20 GB
  disk for one instance. Two instances therefore cannot safely be provisioned
  on the present VM and host capacity. No packages or provider instances were
  installed; the VM was left running as requested.
- The external `/Volumes/LaCie` reports 620 GiB free, so storage may be
  available for a separately provisioned test environment. The Mac has 16 GiB
  physical RAM; the feasibility and isolation of running two Janssen instances
  there alongside `fcnest` have not been established. No external-volume data
  was changed.

Source: https://docs.jans.io/stable/janssen-server/install/docker-install/quick-start/

## Required qualification

Use disposable IdP and resource-AS instances, test users, and a test resource.
Record versions, image digests, draft revisions, endpoint identities, clock
settings, provider configuration with secrets removed, and results. Never save
assertions, access tokens, authentication headers, or private keys in evidence.

1. Verify discovery advertises the expected ID-JAG profile and that IdP and
   resource-AS client registrations support the same profile and credentials.
2. OIDC-login as an allowed user; exchange the resulting ID token for an ID-JAG
   with the resource-AS issuer as audience and the test MCP resource identifier
   as resource. Exchange the ID-JAG for a resource access token.
3. Verify the test resource accepts the token only for the intended issuer,
   audience/resource, subject, and granted scopes. Repeat with wrong audience,
   resource, issuer, client, expired grant, and an untrusted signing key.
4. Deny a second user in enterprise policy and establish that the provider
   rejects the exchange. Check what the IdP actually logs; do not assume it
   records downstream MCP requests.
5. Remove access for the allowed user; measure when new exchanges fail and when
   an already-issued token stops working. Record token TTL and the observed
   residual window, including any introspection or cache behavior.
6. Test key rotation, provider unavailability, reauthentication after login
   assertion expiry, and resource-AS refusal of refresh tokens if disabled.

Gate: each expected acceptance and refusal is observed against real provider
instances, the MCP resource-binding behavior is established, and the measured
offboarding window meets the deployment's stated requirement. A mock provider
or documentation review alone does not pass the gate.

## Hearth MCP server route, 2026-11-05

The experimental `enterprise-mcp` feature now has an inbound authentication
path for the existing `/mcp` server. It accepts AuthPlane's federated-subject
profile only after verifying the ES256 signing key and key ID, authorization
issuer, public MCP resource, scope, expiry, issue time, and an access-token
lifetime of at most 300 seconds. It maps the verified identity provider issuer
and subject to an existing Hearth user; email is not used as an authentication
key. The resulting principal is not an instance admin, and existing team and
machine checks remain in force. Enterprise tokens are not accepted by the
ordinary Hearth API. When enterprise mode is configured, personal Hearth
sessions cannot bypass the enterprise token check on `/mcp`.

Authentication acceptance and rejection are recorded in the append-only audit
log without the bearer token, and an audit write failure denies admission.
The existing personal-session MCP behavior remains when the enterprise
configuration is absent. The configuration is intentionally rejected by
`check_serving`: this code is for isolated tests and cannot be enabled through
the normal server startup until the outstanding security gates pass.

The real MCP route passed a test using an AuthPlane v0.2.3-issued access token,
an isolated PostgreSQL cluster, and Hearth's restricted `hearth_app` database
role. The fixture's authorization issuer was an HTTPS identifier while its
provider endpoints and simulated IdP ran in a loopback-only network namespace;
this is not an independently operated enterprise IdP or a production TLS
service. Tests also covered wrong identity, audience, scope and signature, an
expired or overlong token, an absent issue time, wrong IdP provenance, refusal
of a valid personal session in enterprise mode, ordinary API isolation, and an
injected audit failure. Red/green runs reproduced the missing route, the
long-lived-token acceptance, the session bypass, and audit-failure enforcement.

AuthPlane's issued token remained active after deleting its subject mapping;
its offline verifier continued accepting a revoked token until expiry. The
five-minute cap bounds this experimental server's acceptance window but does
not satisfy immediate offboarding. Automatic authorization-server key
rotation, real enterprise IdP policy, complete agent authority separation,
client-side token exchange and journal integration remain open. Do not enable
enterprise MCP based on these tests. Raw test logs, including failures, are in
`outputs/hearth-code-mode-reconciliation-20261104/enterprise-mcp-server-evidence-20261105.tar.gz`
in the coordinating workspace.
The later combined-run output was observed in the session, but its `/tmp` log
was cleared by a VM restart before archiving. The coordinating workspace has a
labeled observation record at
`outputs/hearth-code-mode-reconciliation-20261104/enterprise-mcp-session-results-20261105.md`;
it is not a replacement for a retained raw test log.
