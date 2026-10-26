# Empty-result extraction review follow-up

Independent P2: array schemas allowed zero results but BrowserSession.extract always waited for the first result match and timed out on a valid empty search.

Current contract:

- Optional `extract.emptySelector` has the existing stable role/name or testId selector shape. No JS, CSS, new browser action or parameterized selector was introduced.
- Guardian permits it only for array output schemas whose minItems is omitted or explicitly 0. Scalars and positive minItems are refused.
- Runtime waits for result matches or a visible empty-state marker. It returns [] only for zero result matches and exactly one visible empty marker.
- Hidden markers do not establish emptiness. No result/empty match retains timeout diagnostics. Multiple visible empty markers fail SELECTOR_AMBIGUOUS; result matches plus a visible empty marker fail EMPTY_STATE_CONFLICT. A disappearing match without empty evidence fails SELECTOR_MISSING.
- Existing plans without emptySelector retain strict missing-result behavior. Inspect the actual site's no-results UI before adding the marker. Because the plan is authoritative and digest-bound, adding this condition creates a new version requiring approval.

Reviewable files in candidate:

- tools/hearth-integrations/src/guardian.mjs: optional field and schema/selector validation.
- tools/hearth-integrations/src/browser.mjs: extract readiness/evidence checks.
- tools/hearth-integrations/test/browser.test.mjs: actual zero result (omitted and explicit minItems0), normal positive result, hidden marker, selector drift and conflicting state.
- tools/hearth-integrations/test/guardian.test.mjs: restriction to zero-permitting arrays and stable selectors.
- examples/search.plan.json, README.md, examples/clients.md, docs/operations/integration-factory.md: inspected marker contract and illustrative example.

Fail first:

`HEARTH_BROWSER_EXECUTABLE='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' node --test --test-name-pattern='array extraction returns zero' test/browser.test.mjs`

`empty-state-red.txt`: 1 test failed on original extraction's real locator.waitFor timeout at getByTestId('result') on the /search?q=no-results fixture. Guardian already accepted the new declarative field, so this proves the runtime regression, not unknown-field rejection. After the runtime fix, `empty-state-focused-green.txt`: 2 focused browser tests passed.

Current actual candidate verification:

`HEARTH_BROWSER_EXECUTABLE='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' npm test`

`empty-state-candidate-full-green.txt`: **14 tests passed, 0 failed, 0 skipped**, 21.9 seconds. Includes all prior browser/MCP/approval/network/cancellation tests and the new zero-result coverage. Minted fixture candidate SHA: `7d67ee003074d985351d92c5933449470ca4aedce811c93e96682a269a4a7f76`.

Candidate `npm run check` passed (`empty-state-candidate-syntax-green.txt`) and updated example plan check passed (`empty-state-candidate-example-green.txt`). All browser tests used only loopback fixtures and the existing installed Chrome; no installs, downloads, remote sites or model calls. No commits or staging. Source inventory refreshed in owned-source-sha256.json; prior inventory preserved separately.
