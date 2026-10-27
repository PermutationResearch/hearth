# Consolidated Hearth deployment — 2026-10-26

**Deployed. Server and authenticated read-only browser checks passed.**
The existing instance now runs Control built from
`90a02b2b2aff4653582205364581f24a030a0628`. Its access address remains
`https://arnauds-macbook-air.tailef449a.ts.net:8445`.
[deployment.json](deployment.json) records exact artifacts and checks.

Only Control was replaced. Host, CLI, console and browser factory source trees
are byte-identical to qualified `2ca3777`, so their installed qualified artifacts
were retained. Configuration, model selection and the RTC appliance are unchanged.
The new Control SHA-256 is
`20f1cb2abcd72730de5e8cb61ff608cc6cc41743208f1e188209cdc78ba7f699`.

## Executed deployment checks

- The offline Linux build passed in 196 seconds with Rust 1.99.1, development
  profile, optimization/debug information/incremental compilation disabled and
  one build job. All 3,557 committed regular files were verified before build
  and again after preparation. `HEARTH_BUILD` names the deployed commit.
- An active-instance backup and the final frozen backup were independently
  restored. New Control reported `schema is up to date`; all 62 migration
  entries/checksums, every original public row and the audit anchor remained
  identical. Both audit chains verified. The final database was checked again
  before service start.
- The final database dump, private application/host archive and manifest have
  SHA-256-verified off-VM copies. A recursive same-pool ZFS recovery snapshot
  was retained. It is crash-consistent while guests run, and does not substitute
  for a portable guest-disk backup. No database restore or rollback is automated.
- The running `/proc/PID/exe` matches the new Control hash. Control, Dex and
  PostgreSQL are active; Control had zero automatic restarts at the final check.
- HTTPS health/readiness, the console index and nine entry assets passed at the
  unchanged address with TLS verification. Asset contents match the retained
  qualified manifest. Dex discovery and the login redirect passed.
- All eight existing thread memories match their journals, with no model calls.
  Installed `hearth heartbox mcp` initialized and listed 22 tools, including
  selected-file review, export, verified import and undo. Seven checked API
  routes, including configuration reload, enforced authentication with HTTP 401.
- `host check local` reached the enrolled Host through SSH/RPC, listed both
  prepared images and reported schedulable capacity. Existing guest inventory,
  running VMM identities, SSD UUID, PostgreSQL durability settings and installed
  appliance hashes were preserved.

## Qualification and remaining boundaries

The [source consolidation](../source-consolidation-2026-10-26/README.md) passed
87 tests, including served configuration-reload APIs, provider/AKV contracts,
OptChat, skills and successor behavior. The unchanged native components retain
the earlier [complete KVM journeys](../hearth-workbench-release-2026-10-26/README.md).
Those journeys, the full console suite/build, full Rust suite and broad Clippy
were not rerun for this deployment. MCP discovery and signed-out HTTP probes
are not evidence of authenticated live publication or tool execution.

Normal Dex sign-in subsequently passed using the existing login after explicit
user authorization. The signed-in overview, running workspace with recent
metrics and an active admitted account, retained thread history, Changes panel
and project-specs empty state rendered. [authenticated-ui.json](authenticated-ui.json)
records this read-only smoke. No model run, guest command, publication/import/undo
or configuration-reload write was started in this browser check. The browser
factory builtin bridge remains opt-in, and no prepared browser runtime was
installed in existing live guests. AKV remains a runnable optional prototype;
no GPU inference or actual AKV/OptChat performance comparison ran.

The first post-build all-file check caught a generated console index copied
outside `dist`. That tracked console source was restored and all committed
files verified again. Rust/Cargo inputs and the qualified embedded `dist` were
unchanged; no production-source correction was needed. An optional slow cache
size scan was interrupted. These are retained preparation events, not passing
checks. Build and source receipts are retained outside disposable checkouts.
The first documentation hook run flagged three static asset checksum contexts
as generic API keys. The full console manifest is retained privately; this
receipt publishes its canonical digest, file count and index hash instead.

Staged-file hooks passed: merge conflicts, case conflicts, large files, JSON
and gitleaks. YAML, TOML, ShellCheck, rustfmt, guarded-table, migration-number
and configuration-eval hooks skipped because no matching files changed. The
pre-push guard is enforced before pushing this record. Private dumps,
credentials, binaries and application state are excluded.
