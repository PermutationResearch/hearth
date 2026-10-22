# Slice 2: control plane — plan

Status: **done 2026-10-16.** All six steps are complete. Next is the web console: [console-c1.md](console-c1.md). It builds on slice 1 (`hearth-host`, commit `f42bfed`).

Step 1 evidence:
- 27 unit tests.
- Red proofs for three guards: clone principal removal, input validation, symlink-safe removal.
- `smoke-slice1.sh` passes 38/38 in the VM, including certificate login on Ubuntu and NixOS, wrong-principal refusal, a clone refusing its source's certificate, and RPC.

Step 2 evidence:
- `hearth-control` has 17 tests against real Postgres 16 in the VM: the full `authorize` table, migrations (idempotent, edited-migration and newer-database refusal), and 13 service tests that drive a real `hearth-host` through its `rpc` handler.
- 8 red proofs. The leave-the-team rule is enforced twice (`visible_team` and `authorize`); its service test goes red only when both are removed, and the table test catches `authorize` alone.
- `scripts/smoke-host-rpc.sh` passes 5/5 over real SSH: enroll, forced-command round trip, no shell for the control key, a mismatched host key refused, audit rows.
- The smoke caught a bug, fixed here: enrollment refused real key files because of their trailing newline.

Step 3 evidence:
- 62 tests in the VM. They include 9 ID-token checks on real ES256 tokens: forged key, expiry with skew, issuer, audience, `azp`, nonce, HS256 confusion, unknown `kid`, unverified email. There are 8 HTTP sign-in tests through the real router: hashed tokens, callback replay, loopback-only redirects, single-use codes bound to the CLI verifier, foreign nonce or key, logout, admin by `sub`, and refusal of insecure serving configs.
- 12 red proofs, 11 red. The exception is the algorithm allowlist: with it removed, jsonwebtoken still refuses HS256 against an EC key, so the allowlist is a second layer no current test isolates.
- `scripts/smoke-login.sh` passes 11/11 against real Dex 2.45.1: `hearth login --no-browser`, with curl playing the browser through Dex's form.
- Choices: reqwest uses rustls with the `ring` provider (aws-lc needs CMake), and jsonwebtoken 11 uses its `rust_crypto` backend. The `hearth` CLI lives in `crates/hearth-cli`.

Step 4 evidence and changes to the plan:
- 70 tests, including 6 certificate tests. These parse the signed certificate with `ssh-keygen -L`: principal, key ID, serial, signing CA, and a 6-minute window inside the certificate itself.
- 8 of 8 guards proven red. The public-key check lives in two places, so its test goes red only when both are removed.
- `scripts/smoke-ssh.sh` passes 11/11 on a real Firecracker machine: Dex login, create and start through the API, `hearth ssh` with a certificate, plain `ssh dev.acme.hearth` through the generated config, a member refused without a grant and let in after sharing, refused again after unsharing, certificates recorded, denials audited, stop and delete through the API.
- **Changed from D7:** signing uses OpenSSH's own `ssh-keygen -s`, not the `ssh-key` crate. It is the reference implementation and adds no dependency.
- **Discovered:** ssh loads `CertificateFile` before it runs `ProxyCommand`, so a certificate the proxy fetches arrives too late for that connection. The generated config therefore fetches it in a `Match host *.hearth exec "hearth cert %n"` block, which ssh evaluates while parsing. The proxy only relays.
- **Known limits:**
  - Revocation means "no new certificates": one already issued stays valid for its five minutes.
  - The guest hostname is the host-side name (`m-…`), not the team's name for the machine.
  - Machines created before the control plane had a CA trust no certificate and must be recreated.
  - Until step 5, `hearth proxy` connects to the guest address directly, so it only works on the host itself.

Step 5 evidence:
- 77 tests, 7 of them for tunnels and idle stop:
  - waking on connect, exactly once under concurrent connects;
  - viewers cannot open tunnels or wake machines;
  - idle versus recently used machines;
  - an open tunnel holding the machine up;
  - a crashed VMM is started, not dialled;
  - `System` is denied on every user-facing path.
- 8 of 8 guards proven red. Where a guard has two layers (the sweep filters open tunnels in SQL and re-checks under the lock), the mutation removes both.
- `scripts/smoke-wake.sh` passes 8/8 on a real machine:
  - plain `ssh` to a stopped machine wakes it in 15 s under nested virt;
  - an open session keeps it running past a one-minute limit;
  - the sweep stops it once idle, audited as `system`/`idle`;
  - the next `ssh` wakes it with its disk intact.
- `smoke-ssh.sh` (11/11) and `smoke-login.sh` still pass, with every SSH connection going through the tunnel.
- **Design notes:**
  - The tunnel asks the host (`show`) before deciding, so the registry stays a cache and a crash is handled on the next connect.
  - Waking and idle-stopping a machine take the same per-machine lock.
  - `hearth proxy` speaks WebSocket over TLS with the OS trust store (`rustls-platform-verifier`, ring provider).
- **Fixed in this step:** builds moved into the VM at step 1, but the committed `Cargo.lock` was never updated after that. The commits for steps 2–4 carried the slice-1 lockfile. `lima-dev.sh` now copies the VM's lockfile back after every cargo run; the one committed here is the one all tests and smokes used, and it builds with `--locked`.

Step 6 (owner decision, 2026-10-16): covered by the three end-to-end smoke tests rather than a separate one. `scripts/smoke-slice2.sh` runs them in sequence and passed in the VM:
- login, 11 checks;
- ssh, 11 checks;
- wake, 8 checks.

That is 30 checks in about 3.5 minutes.

How the "done means" list is covered:

| Done means | Covered by |
|---|---|
| log in | `smoke-login.sh` (and the logins inside the other two) |
| create a machine, stop it | `smoke-ssh.sh` (create, start, stop, delete through the API); `smoke-wake.sh` (created stopped) |
| `ssh` to it by name, which wakes it | `smoke-wake.sh` |
| write a file, disconnect, idle stop, reconnect, file still there | `smoke-wake.sh` |
| a second user without a grant is refused, then gets in after a grant | `smoke-ssh.sh` (also refused again after unsharing) |
| every step leaves an audit row | **Partly end to end.** The smokes check the rows for denials, wake (`machine.start`, reason `wake`) and idle stop (`system`, `idle`). Rows for the other actions are asserted by the service and HTTP tests, not by a smoke. |

Hearth now builds and tests natively in the Lima VM (`scripts/lima-dev.sh`), outside the Mac's shared Rust build queue.

## Goal

A person signs in with their own OIDC provider. They create, start, stop, resize, clone, share and delete machines through `hearth` (CLI) or the HTTP API. They reach any machine they are allowed into with plain `ssh`, VS Code Remote-SSH or `hearth ssh`, using a short-lived SSH certificate. Connecting to a stopped machine starts it, and an idle machine stops itself.

**Done means:** an end-to-end smoke in the dev VM passes with a real OIDC provider (Dex) and real Postgres:
- log in, create a machine, stop it;
- `ssh` to it by name, which wakes it;
- write a file, disconnect, wait for the idle stop, reconnect, and the file is still there;
- a second user without a grant is refused, and gets in after a grant;
- every step leaves an audit row.

## Scope

In:
- the `hearth-control` service and the `hearth` CLI;
- a Postgres registry;
- OIDC login for the CLI (browser + PKCE). The web console reuses the same login later.
- team and machine names;
- per-machine grants;
- the SSH user CA and certificate minting;
- a tunnel gateway with wake-on-connect and idle stop;
- host enrollment and RPC;
- audit.

Out (later slices):
- the web console (it uses this API);
- the mesh / Headscale and more than one host (slice 7);
- model gateway (slice 3), threads (4), forges (5);
- SSH host certificates (per-machine host keys are pinned instead, see D5);
- quotas and billing.

## Decisions

Each decision states the recommendation. **D1, D2 and D3 need your OK.**

**D1. Gateway: SSH over an authenticated HTTPS tunnel, not an SSH server in the control plane.**
- `hearth proxy <team>/<machine>` opens a WebSocket to `hearth-control`. The control plane authenticates the session and checks the grant. It wakes the machine, then splices bytes to the guest's port 22.
- The user's `ssh` runs end to end through that tunnel, with a certificate the guest trusts. The control plane never sees the SSH session in clear text and never holds a user key.
- `hearth config ssh` writes an ssh_config include (`Host *.hearth` → `ProxyCommand hearth proxy %h`), so plain `ssh dev.myteam.hearth` and VS Code Remote-SSH work.
- *Alternative:* a native SSH jump host (`ssh -J gw ...`) via the `russh` crate. It works without the CLI, but it adds an SSH server implementation to audit. Can be added later on the same authorization code.

**D2. Control plane → host: a narrow RPC over SSH with a forced command, not a new daemon.**
- The host's root `authorized_keys` holds the control plane's key with `command="hearth-host rpc",restrict`.
- `hearth-host rpc` reads one JSON request on stdin and writes one JSON response. The control plane pins the host's SSH host key at enrollment.
- This gives an encrypted, authenticated channel with no TLS certificates to manage, no listening port on the host besides sshd, and the same `Host` library underneath.
- *Alternative:* `hearth-hostd` over mTLS HTTP. Worth it when hosts stream metrics (Console "machines" CPU/mem). Revisit in the Console slice.

**D3. Topology in slice 2: the control plane runs on the (single) host.**
- Guest addresses are host-local /30s on TAP devices. Only the host can reach them until the mesh exists (design D3, slice 7).
- So the tunnel endpoint must sit on the host. The registry already models `hosts` and `machines.host_id`, so moving to many hosts changes routing, not the data model.

**D4. Certificates carry a per-machine principal; access is decided when minting.**
- At create/clone, `hearth-host` writes into the guest:
  - `/etc/ssh/hearth_user_ca.pub`;
  - an sshd drop-in with `TrustedUserCAKeys` and `AuthorizedPrincipalsFile /etc/ssh/hearth_principals/%u`;
  - `hearth_principals/root` containing `m-<machine id>`.
  - Ubuntu: `sshd_config.d` is included (checked 2026-10-16 in the CI rootfs). NixOS: set in `guest.nix`.
- `POST /api/v1/ssh/cert {machine, public_key}` mints a certificate valid for **5 minutes** with principal `m-<machine id>`. It is minted only if the caller has a grant on that machine. OpenSSH only checks validity at login, so an open session lives on.
- Sharing and revoking are database rows; nothing in the guest changes. The slice 1 operator key stays, for `hearth-host`'s own `poweroff`.

**D5. Guest host keys are pinned from the registry.**
- `hearth-host` already records each machine's host key at create. The control plane stores it.
- `hearth ssh` and `hearth config ssh` write it to `~/.config/hearth/known_hosts` under the machine's name.
- A host CA (`@cert-authority`) is a later improvement.

**D6. OIDC.**
- Any provider (Kanidm, Authentik, Keycloak, Dex, …).
- CLI login uses authorization code + PKCE with a loopback redirect (RFC 8252). The control plane validates the ID token (`iss`, `aud`, `exp`, `nonce`, signature via JWKS), then issues its own session: an opaque random token, stored as a hash, 12 h, revocable.
- **Dev and tests use Dex** (Apache-2.0, one binary, static users) inside the VM.
- Instance admins are named in config by OIDC subject. Nobody becomes admin by signing in first.

**D7. Stack.**
- Rust: `tokio`, `axum`, `tokio-postgres` + plain SQL migrations, a small runner, `ssh-key` (Ed25519 certificates), `jsonwebtoken`, `reqwest` (rustls).
- No sqlx: its compile-time checks need a database at build time, and builds here wait in a shared queue.
- **Exact crate versions and APIs get checked against current docs before coding**, notably `ssh-key`'s certificate builder and axum's WebSocket upgrade.

**D8. Names.**
- A team slug plus a machine name, both DNS labels. A machine is addressed `<machine>.<team>.hearth` in ssh_config and `team/machine` in the CLI and API.
- On the host a machine's `hearth-host` name is `m-<12 hex of its id>`, so two teams can both have `dev`.

**D9. Idle stop.**
- A machine with zero open tunnels for `idle_stop_minutes` (default 30, per machine) is stopped through the host RPC.
- Connections made directly on the host are not counted. That is fine while only the gateway hands out certificates.
- Threads (slice 4) will add "a thread is working" as a second keep-alive.

## Data model (Postgres)

- `users(id, oidc_issuer, oidc_subject, email, display_name, created_at)`, unique `(oidc_issuer, oidc_subject)`
- `teams(id, slug, name, created_at)`
- `team_members(team_id, user_id, role in owner|admin|member)`
- `hosts(id, name, ssh_endpoint, ssh_host_key, region, arch, enrolled_at, enrolled_by)`
- `machines(id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, disk_gib, guest_host_key, idle_stop_minutes, state, state_checked_at, created_by, created_at, cloned_from)`, unique `(team_id, name)`
- `machine_grants(machine_id, user_id, role in owner|editor|viewer)`:
  - viewer: sees the machine;
  - editor: ssh, start, stop;
  - owner: also resize, clone, share, delete;
  - team admins act as owner on every machine in the team. (Changed 2026-10-22: every
    machine role is an explicit grant. Team admins and owners see every machine and may
    grant roles on it, themselves included, but hold none by default; see `authz.rs`.)
- `sessions(id, user_id, token_sha256, created_at, expires_at, revoked_at, user_agent)`
- `ssh_certificates(id, user_id, machine_id, key_fingerprint, serial, valid_after, valid_before, issued_at)` (append-only)
- `audit_events(id, at, actor_user_id, action, team_id, machine_id, outcome, detail jsonb)` (append-only: `UPDATE`/`DELETE` revoked from the app role)
- `schema_migrations(version, applied_at)`

`machines.state` is a cache: every action asks the host and writes back what the host says.

## API (v1, JSON)

| Method and path | Auth | What |
|---|---|---|
| `GET /auth/login?redirect_uri=http://127.0.0.1:<port>/cb&code_challenge=…` | none | Starts OIDC. Only loopback redirect URIs are accepted for the CLI. |
| `GET /auth/callback` | none | IdP returns here. The control plane finishes the code exchange, then sends a one-time code to the CLI's loopback. |
| `POST /auth/token {code, code_verifier}` | none | CLI exchanges the one-time code for a session token |
| `POST /auth/logout` | session | Revokes the session |
| `GET /api/v1/me` | session | User, teams, roles |
| `POST /api/v1/teams`, `GET /api/v1/teams` | admin / session | |
| `POST /api/v1/teams/:team/members` | team admin | |
| `GET/POST /api/v1/teams/:team/machines` | member | list (filtered by grant) / create |
| `GET/DELETE /api/v1/teams/:team/machines/:m` | grant | |
| `POST …/:m/start` · `stop` · `resize` · `clone` | grant | |
| `PUT/DELETE …/:m/grants/:user` | owner | Share and revoke |
| `POST /api/v1/ssh/cert` | editor | Mint a 5-minute cert (D4) |
| `GET /api/v1/tunnel/:team/:m` (WebSocket) | editor | Wake, then splice to guest:22 (D1, D9) |
| `POST /api/v1/hosts` | instance admin | Enroll a host (D2) |
| `GET /api/v1/audit?team=…` | team admin | |

## Pieces of work

One at a time. Each step is done when its tests pass and each new guard has a red proof.

1. **`hearth-host` for the control plane.**
   - `rpc` subcommand (JSON in/out: create, start, stop, resize, clone, delete, show, list, images). A separate `--json` flag was dropped: `rpc` is the machine interface, and the `show` result now includes the guest host key.
   - `machine create/clone --user-ca <pubkey> --principal <p>` writes the CA, principals file and sshd drop-in into the guest. This goes through the same symlink-safe writers.
   - `guest.nix` reads the drop-in paths.
   - Smoke extended: a cert signed by a test CA logs in as root; a cert with the wrong principal is refused.
2. **Control plane skeleton.**
   - `crates/hearth-control`: config file, Postgres pool, migrations, audit writer.
   - Host enrollment and RPC client (spawns `ssh` with the pinned host key and the control plane's key).
   - Machine CRUD and actions behind an authorization function that every handler calls: `authorize(user, action, machine) -> Allowed | Denied`.
   - Tests: authorization as a pure table test (every role × action), plus DB tests in the VM.
3. **OIDC + sessions + `hearth login`.** Dex in the VM. Tests cover:
   - a forged or expired ID token, a wrong `aud`, a replayed `nonce`;
   - a non-loopback `redirect_uri`;
   - a reused one-time code: refused.
4. **SSH CA + `hearth ssh` / `hearth config ssh`.**
   - The CA key is generated on first start, at mode 0600, outside the database.
   - Mint refused without a grant, and refused for a viewer.
   - Each certificate's serial and fingerprint is recorded.
5. **Tunnel, wake-on-connect, idle stop.**
   - WebSocket ↔ TCP splice, with the open-tunnel count per machine.
   - The reaper stops a machine after it has been idle; a connect during a stop waits, then starts it again.
6. **End-to-end smoke** (`scripts/smoke-slice2.sh`, in the VM, all on one host): runs `smoke-login.sh`, `smoke-ssh.sh` and `smoke-wake.sh`, which together cover the "done means" list (see the table at the top). A curl script fills in Dex's login form, so no test-only bypass exists in the product.

## Dev environment

All in the Lima VM `fcnest`: Postgres 16 (apt, local socket), Dex (release binary), `hearth-control`, `hearth-host`.
- Unit tests run on the Mac.
- DB and e2e tests are built for `aarch64-unknown-linux-musl` and run in the VM. Postgres stays off the Mac, so the Company OS clusters (5432, 5499) are never touched.
- Builds go through the machine-wide queue, batched into one background script per step.

## Risks

| Risk | Response |
|---|---|
| The tunnel is the security boundary for SSH reachability | `authorize()` called in one place for the tunnel and cert minting; tests per role; the guest still requires a valid cert, so a gateway bug alone does not grant a shell |
| CA private key theft = access to every machine | 0600 file owned by the service user, never in Postgres or logs; certs live 5 minutes; key rotation = new CA pubkey pushed at next create plus `hearth-host` re-personalize command (later) |
| OIDC edge cases (clock skew, key rotation at the IdP) | Refresh JWKS on unknown `kid`; 60 s leeway; tests with a rotated key |
| Dependency weight vs. the shared build queue | One background build per step; no sqlx macros |
| Single host = single point of failure | Accepted for slice 2; data model already has `hosts` |
