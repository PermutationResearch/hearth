# Compact workspace revision

The owner rejected the large “Teammates need a team” card. It replaced the product surface with a generic prerequisite explanation. The correction keeps each section recognizable: teammate/resource tables, a task board, a Teams directory and compact overview links. A small setup notice opens the existing team form in place. No invented teammates, machine data or permissions are displayed.

The existing CreateTeam component was extracted without changing its mutation, instance-admin gate, explicit submit, CSRF API, refusal handling or membership refresh. Actual memberships still redirect to their real data before any empty structure is rendered. Opening or cancelling setup makes no write.

The oversized Teams and Overview welcome cards and their unused styles were removed. Team link names are explicit for assistive technology while visible slugs remain available as secondary information.

| Check | Result | Evidence |
| --- | --- | --- |
| In-place setup regression | Failed against the old gate, then passed with table visibility and no write on open/cancel | [red](regression-red.log), [focused](focused.log) |
| Full console suite | 402 tests in 46 files passed | [log](tests.log) |
| TypeScript and configured production build | Passed | [typecheck](typecheck.log), [build](build.log) |
| Desktop/phone, light/dark browser states | 52 passed, including the exact teamless Teammates surface; no page overflow or runtime errors | [log](browser.log), [results](browser-results.json) |
| Independent compact source review | Approved; no actionable correctness, authority or lost-functionality findings. Reviewer inspected source; did not rerun tests/browser/VM work | [source hashes](source-manifest.json) |

An intermediate check caught that showing the team slug changed a link's accessible name. The explicit team-name label fixed it before the passing suite. Existing build peer/chunk and JSDOM canvas warnings remain. No Rust/compiler, live team creation, provisioning, redaction or financial operation ran.

[Desktop Teammates](desktop-dark-teammates-setup.png), [phone Teammates](phone-light-teammates-setup.png), [Overview](desktop-dark-overview-empty.png), [Teams](desktop-light-teams-empty.png). Screenshots use fixture accounts; populated resources are not being asserted for the live account. [Tested static archive](artifact.json).

Guardrail from this correction: prerequisites belong in a compact contextual notice with direct setup. Keep the product's useful structure visible; avoid a generic onboarding billboard for every empty section.
