# Hearth console experience

Latest: the owner rejected the oversized prerequisite card from this first pass. The [compact workspace revision](compact/README.md) supersedes that layout; historical screenshots below describe the first iteration.

The owner asked for a coherent product UI inspired by Monocode, Vercel and Robinhood, then identified the missing Machines and other sections. This pass changes console presentation and workspace discovery. It neither installs Monocode nor changes Hearth's server, permissions, schema, dependencies, wallet authority or purchase handlers.

## Design and behavior

Inspected Monocode's public repository at `26465c620977f3951d0a532a0f7db32c3c179007`, particularly [theme and selection tokens](https://github.com/hardbeat920/monocode/blob/26465c620977f3951d0a532a0f7db32c3c179007/src/styles/index.css) and its sidebar composition. Hearth uses its own components and CSS: charcoal surfaces, quiet separators, compact context headers, restrained color and clearer content hierarchy. No external source or branding was copied into the console.

Machines, Tasks, Teammates, Notes, Skills, Teams and Papercuts now remain discoverable without a team. Teamless routes explain the prerequisite without sending malformed team requests. Existing memberships route to their real team; privileged Audit and Redaction navigation still follows roles. The sidebar groups Build, Knowledge and Manage. The previous hide-until-data-exists behavior was explicitly superseded by the owner's request.

The new Teams directory reads actual `/me` memberships. Instance admins can explicitly create a team through the existing CSRF-protected `/api/v1/teams` endpoint; the UI refreshes memberships after success and retains server refusals. Other accounts receive joining guidance. No team was created or access granted by the agent's browser session.

Overview, Machines, Tasks, Teammates, Notes, Skills, Members, Audit, Papercuts, Inbox, Security and SSH pages share a context/header component. Existing machine telemetry/map/cards, task operations, member controls and account handlers remain. The account Wallet and four conversation harnesses keep their own interfaces.

Usage leads with the known cost subtotal and separate request/unknown/unsettled counts. The chart aggregates recorded requests by day, with monthly aggregation for more than 60 recorded days; its axis explicitly describes recorded days, rather than inventing missing history. Unknown prices remain unknown and are excluded from the known subtotal. Empty accounts get a next step, and loading/refusal never renders invented zero totals. Lifetime token budgets, pagination and complete accounting caveats remain available.

Redaction leads with genuine run state and rule setup. Empty history/profile sections are compact. Publishing still opens the permanent-replacement confirmation, and the complete backup/WAL/audit limitations remain under Scope and limitations. The illustrative text-to-marker diagram claims no scan result or coverage.

## Verification

| Check | Result | Evidence |
| --- | --- | --- |
| Full console suite | 401 tests in 46 files passed | [log](console-tests.log) |
| TypeScript and production build | Passed; existing peer/chunk warnings retained | [typecheck](console-typecheck.log), [build](console-build.log) |
| Focused workspace/machine/task/knowledge cases | 102 passed | [log](workspace-focused.log) |
| Usage regressions against old page | Three failed before implementation | [red log](usage-regressions-red.log) |
| Missing-navigation/team setup regressions | Three failed before implementation; restored navigation, explicit creation, refusal and ordinary-user limits passed | [red log](workspace-discovery-red.log), full suite |
| Built console visual/interaction checks | 48 desktop/phone, dark/light states passed; no horizontal page overflow, no page errors, full nav discovery, disclosures, team form and redaction confirmation checked | [log](console-browser.log), [results](browser-results.json) |
| Existing harness/payment browser regressions | Eight harness layouts plus 36 purchase/recovery scenarios and 16 explicit fixture wallet actions passed; no live funds | [log](harness-payment-browser.log) |

The last copy/style refinements followed the full unit run and passed the final TypeScript/build/browser checks. All UI screenshots use deterministic fixture accounts/data; positive telemetry and charts do not represent the local account or actual machines. [Overview](desktop-dark-overview-empty.png), [Machines](desktop-dark-machines-populated.png), [Tasks](desktop-dark-tasks-populated.png), [Usage](desktop-dark-usage-populated.png), [Redaction](desktop-dark-redaction-empty.png), [phone Usage](phone-light-usage-populated.png), [phone Redaction](phone-dark-redaction-empty.png), [team setup](desktop-light-team-form.png). [Source hashes](source-manifest.json).

Intermediate failures were corrected before the passing checks: the first new browser runner contained a stray parenthesis; the first usage assertion matched two workspace links; TypeScript rejected Playwright-only `exact` options in Testing Library queries. A mobile full-page capture initially placed the sticky header at the previous scroll position; the fixture now resets scroll before each capture. GitHub's rendered directory snapshot was stale; the current API tree and pinned raw source supplied the actual stylesheet path. These failures are not passing checks.

## Durable UX guardrails

- Keep major product sections discoverable before their data exists. Explain missing team/resource setup on a real destination; preserve role restrictions and server authority.
- Match the data model in visualizations: recorded requests are not spend, unknown is not zero, and a completed scan is not universal coverage.
- Keep irreversible actions behind their existing explicit confirmation. Styling work must not publish redaction, create machines, grant access or pay automatically.
- Test fixtures must stay visibly distinct from a genuine account. Do not use a write-disabled qualification preview as the place to demonstrate real account operations.
- Testing Library role queries use exact string names by default; `exact` is a Playwright locator option, not a Testing Library `ByRoleOptions` field.

No Rust/compiler job, production rollout, push, actual provisioning, redaction run or financial action was performed by these checks. The other chat retained its compiler reservation. Local source integration and static-console serving receipts are recorded separately below when completed.
