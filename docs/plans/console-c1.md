# Console C1: the web console over what slice 2 built — plan

Status: **approved 2026-10-16 (C-D1, C-D2, C-D3); all five pieces done (2026-10-17). C1 is complete.** Written 2026-10-16, after slice 2 closed (commit `74636f0`). It refines the "Console" section of [DESIGN.md](../DESIGN.md).

Piece 5 evidence (2026-10-17):
- `scripts/smoke-console.sh --kernel … --rootfs-squashfs … [--out DIR] [-- playwright args]`: Playwright 1.63 with Chromium in the dev VM, against Dex, Postgres, `hearth-control` with the embedded console, and a real Firecracker host. Spec: `web/console/e2e/console.spec.ts`. Two passes: desktop 1280 px in the light theme, phone 375 px (mobile, touch) in the dark theme.
- The "done means" flow, every step asserted:
  - alice signs in through Dex, creates a machine and starts it (a real boot);
  - she shares it with bob as editor and stops it;
  - bob, in his own browser context, sees it, cannot share it, and starts it;
  - alice revokes; bob's open list drops the machine by itself (polling, no reload);
  - the audit log, filtered to the machine, shows create, start, share, stop, bob's start and the revoke;
  - delete is refused while the machine runs, then succeeds once it is stopped;
  - sign-out lands on the signed-out page; `/me` answers 401, and so does a copy of the old session cookie replayed from a fresh client.
- 13 pages and dialogs per pass get an axe scan (WCAG 2.0/2.1 A and AA, zero violations), a no-sideways-scroll check and a full-page screenshot: 26 screenshots per run.
- Passed: `2 passed (1.8m)`, `CONSOLE SMOKE PASSED`.
- 4 of 4 red proofs (mutating the VM copy, rebuilding the embedded console or server, phone pass): table scroll regions without focus; long commands scrolling instead of wrapping; the machine list not polling (bob keeps seeing a revoked machine); sign-out not revoking the session on the server. The last one first stayed green: the browser drops the cookie, so a 401 proved only that. The spec now replays the old cookie, and the mutation fails it.
- Found and fixed by the smoke:
  - form labels included their hints and errors in the control's accessible name ("Disk (GiB) Empty: the image's size"); `Field` now labels with `for` and describes with `aria-describedby` (unit test added);
  - scrollable table areas could not take keyboard focus (`TableWrap`: a named, focusable region);
  - long commands scrolled inside their box at phone width; they wrap now;
  - the delete dialog said it would stop the machine, but the host refuses to delete a running machine; the dialog now says to stop it first and disables delete (unit test added).
- 38 Vitest tests pass. Rust code did not change in this piece; its 99 tests last ran with piece 4.
- **Not covered:** a dark desktop or light phone combination; screen-reader use beyond axe's checks; Firefox and WebKit. Audit details name people by user id, not email (server side).

Piece 4 evidence (2026-10-17):
- Pages: Overview (`/`: each team's machines with state and ssh name; recent audit rows for team admins), Members (`/teams/{team}`), Audit log (`/audit/{team}`: machine, person and outcome filters kept in the address; "Load older" pages by `next_before`; row detail shown), Security (`/account/security`: identity, every browser and CLI session, sign out one or all others), SSH keys (`/account/ssh-keys`: how certificates work, setup commands, certificates issued). The team switcher keeps the section. Navigation shows Audit only to team admins; the account menu lists only Security and SSH keys.
- API: `/api/v1/me` now names the identity provider (`user.issuer`), for the Security page.
- 36 Vitest tests and 99 Rust tests pass; 13 of 13 new rules proven red:
  - admins assign only member/admin, and only owners change or remove owners;
  - the add form is for team admins; removing needs confirming in a dialog;
  - empty audit filters are left out; paging follows `next_before`; filters go into the address;
  - the Audit link and the overview's audit request are for team admins only;
  - the switcher keeps the section;
  - this browser's own session has no "sign out" row button;
  - client names put iOS before macOS (an iPhone's string says "Mac OS X");
  - `/me` carries the issuer (Rust).
- **A real browser** against `dev-stack.sh` with a real host, after creating, starting and SSHing to `acme/dev` with the CLI (and a viewer's refused SSH):
  - Overview listed the team with its activity;
  - the audit log showed every row with details, and the outcome filter narrowed it to the one denial (`?outcome=denied`);
  - bob was made admin; demoting alice, the only owner, was refused with the server's message and the select went back to owner;
  - Security showed the browser and the CLI session; "Sign out everywhere else" signed out 1, and the CLI then got 401 from `hearth whoami`;
  - SSH keys showed the certificate with the same serial (19 digits) and key fingerprint as its audit row;
  - all five pages fit 375 px with no page scroll; no CSP violations.
- **Not done:** paging was proven by tests, not in the browser (the dev log had 8 rows, under one page). The "an owner" wording fix is proven by its test and built, not re-viewed in the browser. Denial rows carry no detail from the server (shown blank). No accessibility scan yet (piece 5).

Piece 3 evidence:
- `web/console`: React 19, React Router 8 (declarative), TanStack Query 5, Vite 8, TypeScript 7, plain CSS tokens (dark default, light by system preference). Built and tested in the VM (`scripts/lima-dev.sh npm …`; `install` builds it before `cargo build --release`, which embeds `dist/`). The build is one external script and one stylesheet, so it runs under the strict CSP unchanged.
- API additions for it: machine replies carry `my_role` (team admins and owners act as owner; others get their grant's role while still members) and `GET /api/v1/images` lists host images without host paths. 3 of 3 red.
- 23 Vitest tests, 16 of 16 rules proven red:
  - mutations carry the CSRF token; a CSRF refusal refreshes it and retries once, other refusals do not retry;
  - a 401 sends the browser to sign in and back to the same page;
  - host key fingerprints match `ssh-keygen -l`;
  - machine names follow the host's rule; crash and forced stops are called out;
  - controls follow the role (viewer: none; editor: start, stop, connect; owner: also share, resize, clone, delete);
  - delete needs the exact name, and the deleted machine is not fetched again;
  - dialogs put the cursor in their first field;
  - the team switcher navigates; the navigation lists only Machines;
  - a server clock slightly ahead reads as "now".
- **A real browser** (the built-in pane) against `scripts/dev-stack.sh --kernel … --rootfs-squashfs …` (real Dex, Postgres, `hearth-control` with the embedded console, a real Firecracker host):
  - signed out → Dex → back on the team's machines;
  - alice created `dev`, started it, shared it with bob as editor, changed its idle limit, stopped it;
  - resize refused a shrink in the form, then grew memory and disk on the host;
  - clone made `dev-copy` with its own address and host key, then delete (after typing the name) removed it;
  - the page's host key fingerprint equalled `ssh-keygen -lf` on the same key;
  - recent activity showed the audit rows;
  - after sign-out (`/me` 401), bob saw `dev` as editor (Start and Connect, no Share, Manage or activity) and started it;
  - at 375 px wide, list and detail pages had no horizontal page scroll (the first try found a hidden table header widening the page, fixed).
- Found in the browser and fixed with tests: dialog focus (React `autoFocus` fires before `showModal()`), page width at phone size, a refetch of a just-deleted machine, "in 1 second" from clock skew.
- **Not done:** the post-delete refetch fix is proven by its test, not re-checked in the browser. No accessibility scan yet (piece 5). `npm run dev` with the proxy needs `public_url` set to the Vite origin and was not exercised.

Piece 2 evidence:
- 97 tests, 10 of them new.
- 14 of 14 rules proven red:
  - only owners make or unmake owners;
  - a team keeps at least one owner (checked under a row lock);
  - removing a member drops their grants on the team's machines;
  - adding never changes an existing member's role (it used to upsert, which let an admin promote someone to owner);
  - `team.view` is limited to members;
  - grants are listed only to whoever may share;
  - the idle limit is owner-only and bounded to 1–1440 minutes;
  - people revoke only their own sessions, and "revoke others" keeps the current one;
  - certificate serials travel as strings (63-bit values lose precision as JavaScript numbers);
  - audit pages do not overlap;
  - the actor filter is case-insensitive.
- After clearing the VM's 12 GB build cache, which had filled its disk and stopped one smoke run, `smoke-ssh.sh` passes 11/11 again. That run includes `hearth team audit`, which now reads `{rows, next_before}`.
- With incremental compilation off and line-table debug info, a full debug and release build takes 1.5 GB.

Piece 1 evidence:
- 87 tests, 10 of them browser-auth tests through the real router:
  - cookie attributes;
  - `return_to` stays on this site;
  - each missing or wrong Origin or CSRF case is refused on mutations;
  - a foreign-Origin tunnel upgrade is refused before the host is asked;
  - CLI and web sessions do not cross;
  - sign-out revokes and clears;
  - CSRF tokens differ per session;
  - the console is served with CSP, SPA fallback, and no escape by `..` or symlink;
  - the API never answers with the console page.
- 11 of 11 guards proven red.
- **A real browser** (the built-in browser pane) signed in through Dex from the Mac, with the VM's ports forwarded:
  - it landed back on `/`;
  - page script cannot see the session cookie;
  - `/api/v1/me` answers with the cookie;
  - a POST without the CSRF header gets 403 and one with it gets 201;
  - the page carries the CSP and `X-Frame-Options: DENY`;
  - sign-out returns 204, after which `/me` returns 401.
- `scripts/dev-stack.sh` runs Dex and the control plane for console work.
- **Not done from C-D3:** idle expiry of web sessions. They expire after `session_hours` (12 h) regardless of use. Idle expiry needs a last-seen write per request and is left for piece 2 or later.

## Goal

A person opens the control plane's URL in a browser, signs in with the organisation's identity provider, and does in the browser everything the `hearth` CLI does today:
- see and manage their teams' machines, members and grants;
- read the audit log;
- see their sessions and certificates;
- copy a one-line command, or open VS Code, to connect.

Every page shows real data from the API. A page whose data does not exist yet is absent from the navigation, never mocked (DESIGN rule).

**Done means:** a browser test in the dev VM, driven by Playwright against real Dex, Postgres, `hearth-control` and a real Firecracker machine:
- sign in;
- create a machine and start it;
- share it with a second user;
- the second user (in another browser context) sees it and starts it;
- the first user revokes, and the second user's page shows it gone;
- the audit page shows those rows;
- sign out ends the session;
- every page passes an accessibility scan;
- the same flows work at phone width.

## What C1 shows, and what waits

| Area | Page | C1 | Data |
|---|---|---|---|
| Workspace | Overview | Machines grouped by team with state and address; recent audit rows for team admins. No prompt box: there are no threads to send it to. | API today |
| | Machines | List, create, start, stop, resize, clone, delete, share; detail: state, address, host key fingerprint, idle limit (editable), connect instructions (`hearth ssh`, ssh config, `vscode://vscode-remote/ssh-remote+<name>.<team>.hearth/root`), audit rows for this machine | API today + small additions |
| | Teams | Members and roles, add by email, change role, remove | needs member endpoints |
| | Audit | Team audit log, filter by machine, actor, outcome | API today |
| | Threads, AI usage, Integrations, Git worktrees, Bots | **Not in C1**: no data yet (slices 3–6) | — |
| Account | Security | Your sessions (created, expires, user agent), revoke one, sign out everywhere; your identity at the provider | needs session endpoints |
| | SSH keys | Certificates issued to you (machine, serial, validity, key fingerprint); the setup commands. There are no long-lived user keys to list, by design. | needs a certificates endpoint |
| | Browser extension, Field notes, HLDD | **Not in C1** | — |

Machine CPU, memory and disk graphs from the reference screenshots are **not in C1**. The host does not report them yet; that needs a host `stats` operation (Firecracker metrics and the zvol's used space) and is proposed as C2.

## Decisions

**C-D1 (needs your OK). Stack: React + TypeScript + Vite, as a static single-page app.**
- The Company OS console already uses React and TypeScript, so the skills and patterns carry over.
- Styling: plain CSS with design tokens (custom properties); no component library, no Tailwind runtime. The screenshots' dark, dense, monospace-accented look is built from a small set of components.
- Routing: React Router; data: fetch plus a small cache (TanStack Query).
- *Alternatives:* SolidJS or Svelte (smaller runtime, less shared knowledge), or server-rendered HTML with htmx (no build step, but live updates and the later thread view get awkward).

**C-D2 (needs your OK). Serving: the control plane serves the built files itself.**
- The build output is embedded into the `hearth-control` binary at compile time (`include_dir`), so an install stays one binary plus Postgres.
- A `console_dir` config option serves from disk instead, for development and for operators who customise it.
- In development, Vite's dev server proxies `/api`, `/auth` and the tunnel to the control plane.

**C-D3 (needs your OK). Browser sign-in: a cookie session, separate from CLI tokens.**
- `GET /auth/web/login` starts the same OIDC flow as the CLI. Our PKCE leg runs server-side, since the browser cannot hold a loopback listener.
- On success the callback sets `hearth_session`, a cookie that is HttpOnly, SameSite=Lax, Secure under https, and path `/`. It holds a session row like the CLI's, marked `kind = 'web'`. Default lifetime is 12 h, with idle expiry.
- Every state-changing request authenticated by cookie must carry an `Origin` header equal to `public_url` and a `X-Hearth-CSRF` header matching a per-session token, otherwise 403. The tunnel WebSocket checks `Origin` the same way. Without that, a hostile page could drive a signed-in browser (cross-site WebSocket hijacking).
- Bearer tokens keep working for the CLI and never come from cookies.

**C-D4. Visual direction.**
- Dark by default, with a light theme; dense tables; monospace for names, addresses and serials.
- No gradients, no glassmorphism, no stock illustrations.
- The lighthouse header image in the reference is someone else's art and is not reused. If the home page wants a header, it is drawn for Hearth or left out.

## API additions C1 needs

All go through `authorize()` and the audit log like every existing endpoint; each gets service tests and red proofs.

| Endpoint | Who | Notes |
|---|---|---|
| `GET /auth/web/login`, cookie-setting `/auth/callback` branch, `POST /auth/web/logout` | anyone / session | C-D3 |
| `GET /api/v1/csrf` | cookie session | Returns the session's CSRF token for the SPA |
| `GET /api/v1/teams/{team}/members` | member | Email, display name, role |
| `PATCH /api/v1/teams/{team}/members/{email}` `{role}`, `DELETE` | team admin | Refuse removing or demoting the last owner |
| `GET /api/v1/teams/{team}/machines/{machine}/grants` | owner | For the share dialog |
| `PATCH /api/v1/teams/{team}/machines/{machine}` `{idle_stop_minutes}` | owner | 1–1440 |
| `GET /api/v1/me/sessions`, `DELETE /api/v1/me/sessions/{id}`, `DELETE /api/v1/me/sessions` | self | Revoke one or all others |
| `GET /api/v1/me/certificates?limit=` | self | From `ssh_certificates` |
| `GET /api/v1/teams/{team}/audit?machine=&actor=&outcome=&before=` | team admin | Filters plus cursor paging on the existing endpoint |

## Pieces of work

One at a time; each is done when its tests pass and new guards have red proofs.

1. **Browser sign-in and safety.** Web login, cookie sessions, CSRF token, `Origin` checks on mutations and on the tunnel upgrade, and static serving (embedded plus `console_dir`).
   - Tests:
     - a cross-origin POST is refused;
     - a request without the CSRF header is refused;
     - a cookie never authenticates the CLI's bearer path, and the other way round;
     - logout clears the cookie and revokes the row;
     - a WebSocket upgrade from a foreign `Origin` is refused.
2. **API additions** in the table above, with service and HTTP tests.
3. **Shell and Machines.** `web/console`: layout, sign-in redirect, team switcher, the Machines list and detail, create, actions, share dialog, connect panel. Component tests with Vitest for the pieces that hold logic, such as the state badge rules and the form validation.
4. **Teams, Audit, Account (Security, SSH keys), Overview.**
5. **Browser end-to-end** (`scripts/smoke-console.sh`): Playwright in the VM against the real stack, running the "done means" flow. It also runs an axe accessibility scan per page and a phone-width pass. Screenshots of each page go to the PR for review.

## Risks

| Risk | Response |
|---|---|
| Cookie sessions add a CSRF and cross-site WebSocket surface the CLI never had | C-D3 checks in one middleware; tests for each refusal; the tunnel `Origin` check gets its own red proof |
| Building and bundling JS from the Mac | Build and test in the VM like the Rust code (`lima-dev.sh` gains `npm` support); `node_modules` stays in the VM |
| Disk on the Mac (6.8 GiB free at the end of slice 2) | Node toolchain and Playwright's browser live in the VM. The browser for e2e is installed once in the VM (~0.5 GB). |
| Building pages ahead of their data | Navigation only lists pages whose data exists; enforced by a test over the route table |
| Visual polish takes unbounded time | C1 targets clear and consistent, not final. A design pass (with the `ui-ux-pro-max` or `frontend-design` skill) is a separate step after the flows work. |
