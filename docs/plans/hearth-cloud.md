# Hearth Cloud: the parts no plan covers

**Status:** plan, 2026-10-22. Nothing in it is built.

**Where things stand.** One control-plane instance is one organisation,
and its instance admin is the operator. The architecture diagram's "Hearth
Cloud" box, the same control plane run by an operator for many customers,
was until this plan only a box on a diagram. Everything that would turn the
instance into a commercial multi-tenant service was unwritten. This plan is
its first written design. Nothing in it has been built or tested.

Four kinds of thing, kept apart:

- **Built, with tests:**
  - metering every minute, and monthly statements per team (migration 31;
    `GET /api/v1/billing`, `hearth-control team bill`);
  - placement and quotas (migrations 28–29);
  - several control-plane instances sharing one database (relay, leases,
    graceful hand-off);
  - backup, replication and point-in-time restore scripts, run only on
    disposable pools, never on a real host.
- **Built as components, not wired:** the keyless gateway's grants,
  accounting, proxy and meter (C07). No guest's traffic goes through them
  yet.
- **Planned elsewhere, not built:**

  | Item | Plan |
  |---|---|
  | Multi-host enrollment, relocation, drain, HA and regions | [gap closure](2026-10-18-shipping-and-overalls-gap-closure.md) P3.1–P3.3; [completion](implementation-completion.md) C17 |
  | The gateway's production ingress | C07 |
  | Repositories through a forge broker | C12 |
  | Monitoring and upgrade drills on a real host | C14 |

- **Only on the diagram until now, and in this plan:**
  - organisations;
  - sign-up;
  - payments;
  - customer hosts attached to a hosted control plane;
  - the operator's model keys per organisation;
  - external service connectors (Gmail, Google Calendar, Exa, GitHub as a
    tool);
  - support;
  - export and deletion.

The release licence is decided: the MIT License with an OpenAI/Anthropic rider (2026-10-22), which replaced MIT OR Apache-2.0 (`f04a220`). It is not OSI open source.

**Describing the hosted offering.** Any description of it, whether a status
page, an investor note or an answer about what Hearth Cloud is, should lead
with the last list. The sovereignty and self-hosting constraints are in the
design; the commercial machinery is in this plan only.

Two rules hold throughout:

- **The self-hosted product never depends on the cloud.** "No managed cloud
  dependency on the critical path" (`DESIGN.md`). Everything here is an
  operator mode of the same binary, off by default.
- **No prices here.** Pricing, allowances and margins stay out of this plan and
  out of the architecture (`ARCHITECTURE.md`, "Scope and release boundaries").
  The separate economic model is [hosted economics](hosted-economics.md): list
  prices and the placement model today, measurements once the gates in it
  pass. The owner sets the final price points.

## 1. Organisations on one control plane

**Today** one instance is one organisation:
- one OIDC issuer (`[oidc]`);
- instance admins named in `control.toml`;
- teams that the local admin or instance admins create.

An operator running the instance would be every customer's instance admin.

**Needed.**
- **An organisation** above teams. It owns its teams, its attached hosts,
  its billing account and its sign-in settings.
- **Two roles above teams:**
  - **the operator**, today's instance admin, who keeps the
    instance-wide surfaces (hosts, capacity, the providers' own keys,
    redaction profiles);
  - **the organisation admin**, who gets those same views for their own
    organisation only.
- **An organisation boundary on every instance-wide surface.**
  Team-scoped routes (notes, papercuts, audit, eval suites, machines)
  already authorize through team membership. The surfaces that are
  instance-wide today must be scoped by organisation for everyone but the
  operator:
  - host capacity (`/api/v1/hosts/capacity`);
  - every team's billing (`/api/v1/billing`);
  - redaction profiles and runs (`/api/v1/redaction`);
  - the models and their keys, which `control.toml` configures for the
    whole instance (§5).
- **The operator still reads no threads.** `ViewThread` needs a machine
  role; instance admins have none, and that stays so. Support access is
  §7.
- **A migration** adds `organisations`, puts `org_id` on teams and hosts,
  and moves every existing row into one default organisation. A
  self-hosted install keeps working, with one organisation it never sees.

**Decisions for the owner.**
- One operator identity provider federating each organisation (Dex
  connectors), or an issuer per organisation.
- Whether PostgreSQL row-level security backs the application checks, or
  the application checks stand alone, as they do today.

**Tests.** An authorization matrix across two organisations, in the style
of `authz_table`. Every list route, read as organisation A, shows nothing
of B. A red proof drops the organisation filter from one list.

## 2. Sign-up and onboarding

**Today** a person exists once they sign in through the configured issuer.
A team admin can add only someone who has signed in once. Email
verification is recorded (`users.email_verified`, migration 23).

**Needed.**
- **Sign-up** creates an organisation and its first owner, records
  acceptance of the terms, and starts with small quotas: the existing quota
  mechanism with low defaults.
- **Invitations** by email, so a teammate need not sign in before being
  added.
- **Abuse limits:**
  - sign-ups per address and per network, rate-limited;
  - a verified email before any machine starts;
  - a cap on machines while an organisation has no payment method (§3).
- **Onboarding:**
  - a first team;
  - a host attached (§4) or managed capacity chosen;
  - a first machine;
  - a first thread.

  The console already has every step but the first two.

**Decisions.** Open sign-up or invitation only at first. Which identity
providers to offer.

**Tests.**
- From sign-up to a first answered thread, on the scripted stack (Dex, the
  control plane, a scripted model).
- The rate limits and the unverified-email refusal, each with a red proof.

## 3. Payments, invoices and tax

**Today** statements price a team's month exactly, in integer micros. The
billing runbook lists invoices, payment, tax, credits and discounts as not
built.

**Needed.**
- **A billing account** per organisation, rolling up its teams' statements.
- **Month close.** A finalized statement becomes an immutable invoice
  record, holding the digest of the samples and ledger rows it priced.
  Later corrections are credit notes, never edits.
- **A payment provider** with hosted checkout. No card data reaches Hearth,
  and webhooks are verified and idempotent.
- **Tax**, from the provider's tax service or a stated manual rule.
- **Credits and discounts**, as their own lines.
- **Non-payment.** New machines and model calls stop; nothing is deleted;
  data stays exportable (§8).
- **Roll-up of old samples**, already noted in the runbook as needed at
  scale.

**Decisions.**
- The provider.
- Currencies and tax approach.
- What non-payment stops, and after how long.
- Whether attached hosts (§4) are billed for compute.

**Tests.**
- A statement and its invoice agree to the micro.
- A webhook delivered twice changes nothing.
- A month closed twice gives one invoice.
- A suspended organisation keeps its data and can still export.
- Red proofs for each.

## 4. Customer-attached hosts on a hosted control plane

**Today** the local admin enrolls a host (`hearth-control enroll`), and the
control plane reaches it over SSH. P3.1 plans authenticated outbound
enrollment for hosts behind NAT.

**Needed, beyond P3.1:**
- **An organisation owns its attached hosts.** Placement puts only that
  organisation's machines on them; managed hosts are shared.
- **Enrollment tokens** issued to an organisation admin: short-lived, one
  use, bound to the organisation, and revocable along with the host.
- **A version policy.** The live-usage page already shows when a host runs
  a different build. A hosted control plane needs a supported range, and to
  refuse new machines outside it.
- **Placement mixes** attached and managed hosts by the organisation's
  choice.

**Tests.**
- No placement crosses organisations, under concurrency.
- A revoked host's token and reports are refused.
- A host outside the supported version range gets no new machines.

## 5. The operator's model keys

**Today** models are configured instance-wide, each with its key file in
`control.toml`. The ledger records every call's price, and statements bill
model calls. The keyless gateway's components exist; production ingress
does not (C07).

**Needed.**
- **A model catalogue per organisation:** the operator's models, and the
  organisation's own keys.
- **Organisation keys** are stored encrypted, used only for that
  organisation's calls, and never reach a guest.
- **Spending limits per organisation**, on top of thread and team budgets.
- **The operator's model calls** reach statements at the price the ledger
  recorded. The existing model line already does this.

**Depends on** C07's production ingress.

**Tests.**
- Organisation A's key is never used for B's call.
- A spending limit stops calls.
- The ledger and the statement agree.
- A key never appears in a journal, a guest or a log.

## 6. External service connectors

**Today** none exists. The diagram draws Gmail, Google Calendar, Exa,
GitHub and other services behind the gateway. Tools already come in two
classes:
- an `Outside` tool needs approval in `auto` mode, like the test `deploy`
  tool;
- the lifted MCP host (`crates/agent/tools/src/mcp_host.rs`) can serve
  remote tools.

**Shape.**
- **Connectors run in the control plane, never in a guest.** Each is an
  `Outside` tool, or an MCP server the control plane runs.
- **The starter's own credentials.** A thread acts as its starter, so it
  uses only the OAuth tokens that person connected. Tokens are stored
  server-side, refreshed, and revocable.
- **Read-only first.** Search and read before send or write. Every write
  waits for an approval.
- **Journaled.** Arguments and results are journaled, inside the
  redaction coverage like any tool's.
- **App registrations.** The operator registers its own for Hearth Cloud;
  a self-hoster registers theirs. Nothing is shared.

**Decisions.**
- Which connectors come first.
- Read-only or writing.
- Native tools or MCP servers.

This section is not cloud-only: self-hosted teams get connectors too.

**Tests.**
- Each connector against a local fake of its API.
- A write waits for an approval.
- A token never reaches a journal or a guest.
- A revoked token stops calls.
- Another person's token is never used.

## 7. Support and incident response

**Today** there are runbooks for monitoring (alert rules, not yet loaded),
upgrade and rollback, backup and restore, and recovery. None says how an
incident is run, or how support reaches a customer's work.

**Needed.**
- **An incident runbook:** severities, who is paged, customer
  communication and a status page, and a post-incident review.
- **Support access** a customer grants: limited in time, scoped to one
  machine or thread, revocable, and audited. Never impersonation, and
  never standing operator access.
- **Service objectives** for the control plane and managed hosts, measured
  from the monitoring rules.

**Decisions.** The service objectives. Whether support access exists at
all at first.

**Tests.**
- A granted access expires and is audited.
- An expired or revoked grant is refused.
- An incident drill on a staging installation, recorded like the backup
  drills.

## 8. Customer data export and deletion

**Today:**
- **Historical redaction** replaces secrets in every store of its
  coverage table (`redaction_stores`).
- **Journals and the audit trail** are append-only with hash chains
  (migration 27).
- **Backups** go off-host.

Nothing exports an organisation or deletes one.

**Needed.**
- **Export.** An organisation's archive: machine disks (`zfs send`), thread
  journals, notes, eval suites, statements and its audit trail.
  - **What it covers.** The redaction coverage table, which already lists
    every store holding text, so a new store cannot be forgotten.
  - **The archive is signed.**
- **Deletion.**
  - **The conflict.** Append-only tables, hash chains and backups all
    conflict with erasure.
  - **Two designs:** delete rows and re-anchor the chains, keeping
    tombstones; or encrypt each organisation's payloads under its own key
    and destroy the key.
  - **Backups age out** within a stated retention window.

**Decisions.**
- Deletion or key destruction.
- Backup retention.
- Data residency and regions.
- The legal basis (for example the GDPR) the operator commits to.

**Tests.**
- An export holds every store in the coverage table.
- After deletion, no row of the organisation remains outside the stated
  tombstones.
- A restored backup older than the retention window is refused.
- Red proofs for each.

## Phases

1. **Organisations (§1).** Everything else hangs on the boundary.
2. **Sign-up, onboarding (§2) and attached hosts (§4).** Attached hosts
   come after P3.1.
3. **Support and incidents (§7)** and **export and deletion (§8)**, before
   the first paying customer.
4. **Payments (§3).**
5. **The operator's model keys (§5),** after C07.
6. **Connectors (§6).** Independent of the rest, and useful to self-hosters:
   can start any time after §1.

## Not in this plan

- Fleet, HA and regions: P3 and C17.
- The gateway itself: C07.
- The forge broker: C12.
- Statements and metering: built.
- Backup, monitoring and upgrade drills: C14.
- Prices.
