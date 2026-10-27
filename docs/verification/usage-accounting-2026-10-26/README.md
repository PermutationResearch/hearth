# Usage accounting correction — 2026-10-26

**Deployed and authenticated browser checks passed.** Source `dfb9f0f2fe8be6d3eb51b63074f5bb20067b842a`
serves the existing address unchanged. [deployment.json](deployment.json) records
build, runtime and recovery evidence.

The Scope popup is now a visible radio group with native keyboard behavior.
Owners/admins can select Whole team; other members see the permission requirement.
Measured usage, failed attempts and missing prices are reported separately.
Failed-attempt review filters the displayed page and shows normalized historical
failure reasons, with a provider usage link for ChatGPT plan-limit errors.
Raw provider errors remain private. Unreported cache counts stay unreported.

The live ledger has 19 attempts: 15 with input/output measurements and four
failed without them. Three earlier requests hit a ChatGPT subscription-sharing
limit; one returned unreadable content. No per-call prices were configured.
Those historical counts and missing costs were preserved rather than fabricated
or repriced. The UI now explains them without presenting every failure as a
broken token measurement or implying that an unknown cost is free.

All 443 console tests, all eight default-feature telemetry/API integration tests,
application/browser-test TypeScript and the console build passed. Both new API
checks and all three UI regression cases were run red against the old production
code before the fix. Scoped Rust review covered the usage method and telemetry
tests at `dfb9f0f`, with no dirty Rust source and no blocking findings.

The Linux dev-profile build passed in 91 seconds; all 3,560 committed regular
files were verified before and after build. Two restored-database rehearsals and
the final frozen-database comparison preserved every public row, migration
checksum and audit anchor; schema remains 62 with no new migrations. Control and
console were replaced while guests retained their VMM identities. Configuration,
Host, CLI and appliance were retained. Backups and a verified off-VM copy are
indexed in the receipt; the same-pool ZFS snapshot is not a portable guest-disk
backup. Recovery is deliberate, with no automated database restore.

The authenticated browser passed both scope selections, 15/19 report coverage,
failed count 4 and filtered historical failure review. No live model call was
started for this verification. Full native journeys, full Rust tests, broad
Clippy and the live-data Playwright stack were not rerun.

Source hooks passed merge/case conflicts, size, gitleaks and rustfmt. Other source
hooks skipped with no matching files. The record's staged hooks and pre-push
guard are run before publication. Retained logs contain existing React key and
jsdom canvas warnings, plus a non-failing Vite chunk warning. The first default-
sandbox console invocation failed before tests with EPERM; the approved run passed.
