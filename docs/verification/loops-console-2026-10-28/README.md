# Loops phase 2: the console section and the starting prompt (2026-10-28)

**Plan:** [loops](../../plans/loops.md), phase 2 and its "As built (phase 2)"
section.

**Source:** branch `feat/loops-console`, from `slice-2/control-plane`
`9315209`. The implementation is commit `b97510e`; the red proofs and this
record are the commit after it.

**Where it ran:** macOS (aarch64).
- **Rust:** plain `rustc` in a worktree outside `$HOME`, a debug profile,
  `-j 3`, and a throwaway PostgreSQL 16.14 cluster (UTF8).
- **Console:** Vitest 5.0.5 and TypeScript 7.0.2 from the only installed
  console `node_modules` on the Mac, an older copy under
  `docs/.review-gaeD85`. The main checkout's `web/console/node_modules`
  link points at a cache folder that no longer exists. That older copy
  lacks `@privy-io/*`, `viem` and `@xterm/*`; see "Not run".
- Nothing ran in `fcnest`, and the committed `check` scripts, which go
  through `scripts/lima-dev.sh`, were not replayed there.

## Checks

| Check | Result |
| --- | --- |
| `vitest run tests/loops.test.ts tests/pages.test.tsx` | 77 passed: 5 new helper tests, 4 new Loops page tests, and the rest of the page tests |
| `vitest run`, the whole console | 52 files and 450 tests passed. The 16 failures are all `tests/embedded-wallet.test.tsx`, which needs `@privy-io/*`, missing from the copy used |
| `tsc --noEmit` | 16 errors, all in `TerminalPage.tsx`, `terminal-images.ts`, `tests/terminal-browser/image-test.ts` (`@xterm/*`) and `payments/PrivyBridge.tsx` (`@privy-io/*`, `viem`); none in a changed file |
| `tsc --noEmit -p e2e` | clean |
| `cargo clippy -p hearth-control --all-targets --keep-going --locked --offline -- -D warnings` | clean |
| `rustfmt --check` on the changed Rust files | clean |
| `scripts/check-before-commit.sh` on `b97510e` | all hooks passed or skipped |
| `tests/loops.rs` on macOS | `started_by_id` is checked and passes. Every loop test then fails, here and on the base commit, at the workdir state script's `/usr/bin/setpriv`, which macOS lacks. They are Linux tests |

## Red proofs

Each is in `tests/mutations/<name>/`. Every defect was applied to `b97510e`
and its guarding test was run on the Mac: the console ones with Vitest, the
Rust one with `cargo`. Each failed with output matching its `expect` and
was reversed afterwards.

| Mutation | Guard | Result |
| --- | --- | --- |
| `console-loop-resume-only-starter` | Resume is offered only to the loop's starter | caught |
| `console-loop-stop-asks-first` | stopping asks first | caught |
| `console-loop-viewer-no-controls` | a viewer gets no Pause | caught |
| `console-loop-starts-from-template` | a new loop's prompt starts as the starting prompt | caught |
| `console-loop-budget-left-floor` | the budget left never goes below zero | caught |
| `loop-json-names-its-starter` | the loop JSON carries `started_by_id` | caught at its assertion, before the macOS-only `setpriv` failure |

## Not run

- **Linux `tests/loops.rs`.** It needs `setpriv`, so it runs in `fcnest` or
  on another Linux host.
- **A full typecheck and the wallet tests** against the console's current
  dependencies. That needs `npm ci` for `web/console`.
- **A visual check in a browser.** Building the console needs the same
  missing packages. The page's structure and behaviour are covered by the
  DOM tests above, not by a screenshot.
- **Phase 3,** a real loop on the local model server.
