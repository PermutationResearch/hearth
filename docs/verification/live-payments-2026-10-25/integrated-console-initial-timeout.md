# Initial integrated-checkout test timeout

The first full `npm test` run in `/Users/cno/hearth/web/console` exited 1: 351 passed and one test timed out at the unchanged 5,000 ms limit. The test was `loads the wallet only on source selection and requires separate login and creation actions` at `tests/embedded-wallet.test.tsx:114`. The stdout is retained in `integrated-console-tests.log`; stderr reported `Error: Test timed out in 5000ms.` Two jsdom canvas-not-implemented notices also appeared.

Without source, assertion or timeout changes, the wallet file passed all ten tests with `--maxWorkers=2`, then the full suite passed all 352 tests with the same worker bound. This is evidence of a successful bounded retry, not a proved single-cause diagnosis or a claim that the initial run passed.
