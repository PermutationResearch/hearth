# Permanent hosting: a published app, not a preview

**Status:** design, 2026-11-02. Sequence 2, after [guest egress](guest-egress.md).
Makes one thing true: a port on a machine can be published at a name you can
open from anywhere, revoke, and read in the journal.

Today's `expose_port` is a preview: 60–480 minutes, signed in through a console
handoff, invisible to anyone outside the team. The card in [MCP cards](mcp-cards.md)
cannot use that, and neither can a person who wants to send someone a link.

## What exists today

| Fact | Where |
|---|---|
| A preview is served at `<token>.<[preview] domain>`, one 26-character base32 label, 128 bits of randomness | `previews.rs:130-170` |
| Entry is a one-time code the console mints for a signed-in session, traded for a `__Host-` cookie scoped to that preview host; every request rechecks preview liveness, the console session, and the right to view the machine | `previews.rs:1-20`, `preview_proxy.rs:1-27` |
| 20 live previews per machine; 60 minutes default, 480 maximum; revocable; `port.exposed` / `port.revoked` | `previews.rs:19-27`, `threads/previews.rs` |
| Requests reach the app with `Host localhost:<port>` | `tools/expose_port.rs:20` |
| TLS is the operator's: `[preview] domain` is documented as needing wildcard DNS and a certificate where TLS ends; the scheme comes from `public_url` | `config.rs:190-196`, `previews.rs:36-60` |
| No reverse proxy ships with Hearth; deployment is systemd and NixOS units | `deploy/` |
| The console refuses framing; preview hosts are never the console's host | `console.rs:17`, `previews.rs:100-110` |

## What publishing changes, and what it must not break

A preview is **secret by construction**: an unguessable label plus a signed-in
session. A published route is **public by intention**: a name a person can put
in a message. That is a different threat model, and the design has to say so
everywhere the feature appears — in the tool's description, the approval
question, and the machine page.

- **Keep the preview.** `expose_port` stays the default for "look at my dev
  server". Publishing is a separate, explicit, approved action.
- **A published route is a record, not a tool call.** It has no expiry by
  default, no console cookie, and it dies with the machine.
- **The name is chosen, not random.** `<name>.<domain>`, checked for collisions
  and refused if it looks like a preview token (26 base32 characters).
- **The app is the customer's.** Hearth serves bytes and writes a row; it does
  not scan, sign, or WAF the app, and the page that publishes must say so.

## Decisions

| ID | Decision | Why |
|---|---|---|
| H-1 | **`expose_port` keeps its 60-minute default and its signed-in handoff.** `publish_port` is a new tool, `Class::Outside`, so it waits for a person in every mode | Publishing an app to the internet is not the same act as opening a dev server to the team |
| H-2 | **A new table, `hosting_routes`**, not a column on `machine_previews`: `id, host, machine_id, thread_id, port, owner, visibility, created_at, expires_at null, revoked_at` | Preview rows are per tool call and always expire; a route has no call and may be permanent |
| H-3 | **Two visibilities:** `public` (anyone with the name) and `link` (a capability suffix, for a demo you do not want indexed) | The card wants `link`; a real app wants `public`; neither wants a console handoff |
| H-4 | **TLS: per-host certificates on demand, not a wildcard**, through Caddy in front of the control plane with `on_demand_tls` gated by an ask endpoint that answers only for a live route | A wildcard certificate needs DNS-01 credentials. On-demand HTTP-01 needs only ports 80/443, and the ask endpoint stops Hearth becoming a certificate factory for arbitrary names. A wildcard with the operator's DNS plugin stays an option |
| H-5 | **The control plane still does the routing.** Caddy terminates TLS and forwards to it; published hosts are matched exactly against the table, before the preview-token path | One place decides what a Host may reach; the proxy that already forwards over `ssh -W` is reused |
| H-6 | **A published request passes the public `Host`**, plus `X-Forwarded-Proto` and `X-Forwarded-Host`; previews keep today's `localhost:<port>` | Apps build absolute URLs from `Host`; a preview wants to look local, a published app must look public |
| H-7 | **Every route is a journal event** (`host.published`, `host.revoked`) with the person, the host, the machine and the port; the machine page lists live routes with a revoke button | The audit trail is the product, and a public name is exactly what a person later needs to find and remove |
| H-8 | **Limits:** 20 routes per machine, 200 per team, one route per `host`; a revoked or expired route frees its name only when the row is gone | Bounded like previews, and no silent name takeover |
| H-9 | **No bandwidth or WAF promise.** The hoster's uplink and DDoS protection are the boundary, and the operator page says so | Claiming more than the design provides is how a hosting feature becomes an incident |

## Slices

**2a — the record and the tool.** Migration (next free after 0086) with
`hosting_routes`; `publish_port { port, name, visibility, expires_in? }` as
`Class::Outside`, approval-aware; revoke from the console and the CLI; the
journal events; the machine page list. Served by the existing preview proxy
under the operator's current wildcard DNS and certificate, so this slice needs
no TLS work.

**2b — TLS without a wildcard.** A Caddy unit (`deploy/systemd/hearth-edge.service`,
`deploy/nixos/edge.nix`), `on_demand_tls` with
`ask http://127.0.0.1:<port>/api/internal/tls/ask`, and that endpoint answering
`204` only for a live route. The operator adds one DNS record (`*.apps.example`
or the exact names) and nothing else.

**2c — link mode.** The capability suffix from [MCP cards](mcp-cards.md) MC-3,
shared by the card and the standalone link: `<host>/?k=<secret>`, minted per
person and session, short-lived, revocable, never journaled in full.

## Acceptance

- Publish port 8080 on a machine as `nextcloud`, then open
  `https://nextcloud.apps.example/` from a phone that has never signed in to
  Hearth: the app answers, and its page sees `Host: nextcloud.apps.example`.
- The same app at a preview URL still sees `Host: localhost:8080`, and still
  needs the console handoff.
- Revoking the route returns 404 within two seconds, and the certificate ask
  endpoint answers 404 for that name afterwards.
- A name that is not a live route gets no certificate: `curl` to
  `https://made-up.apps.example/` fails the handshake, and the CA is never
  asked.
- `host.published` and `host.revoked` name the person; the machine page lists
  and revokes; the CLI shows the same rows.
- In `ask` mode, `publish_port` waits for a person; the approval card says the
  app will be reachable from the internet.
- Deleting the machine removes its routes, and the names stop serving content
  before the rows are gone (the proxy checks the machine, not only the row).
- A route for machine A cannot be made to serve machine B's port, and a
  published host cannot reach the console or a preview host.

## Not in scope

Customer-owned domains (CNAME or custom certificates), a CDN, a WAF, per-route
auth providers, HTTP/3, geographic routing, a public directory of published
apps, and any promise that a published app is safe — that is the app's
business, not the proxy's.

## Risks

- **A public port is not a preview.** The approval text must be blunt, because
  the failure mode is a person publishing an admin page with no password.
- **ACME rate limits.** On-demand issuance without the ask endpoint is an abuse
  vector and a way to burn a provider's limit; the ask endpoint is not optional.
- **DNS is the operator's.** A wildcard A record is a precondition, not a
  feature, and the operator page must say what to add before the tool appears.
- **Name squatting inside a team.** First come, first served per team, with the
  team admin able to revoke; a later per-team namespace is not in this slice.
