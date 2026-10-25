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

## Source integration and serving

The first console pass was integrated as `7d873b6`; the compact correction was integrated as `8b3ed36`. All 55 unrelated dirty/untracked paths retained bytes and modes during the correction, and the index was empty afterward. The entire tracked console tree and ignored public build setting match the qualified candidate. The [receipt](../integration-serving-receipt.json) records both cutovers and the tested archive digest.

The compact build is served on the genuine local Hearth backend at `http://127.0.0.1:5199`. Its archive digest was checked before copying static assets; prior assets were retained, and health/readiness returned `ok`/`ready`. No Rust compilation, database mutation, machine provisioning or payment was performed.

[Staged hooks](staged-hooks.log): merge/case conflicts, file size, JSON and gitleaks passed. YAML, TOML, shellcheck, Rust formatting, column/migration and eval guards skipped because no matching files were staged. Independent review approved both the initial and compact source changes; these approvals do not establish the owner's subjective design acceptance.
