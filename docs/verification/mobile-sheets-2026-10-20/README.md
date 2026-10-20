# A20: mobile sheets are modal (2026-10-20)

Platform: aarch64 `fcnest`, Node in the VM, Vitest + Testing Library on jsdom,
through `scripts/lima-dev.sh`. jsdom records `inert` but does not enforce it;
real-browser keyboard and screen-reader checks were not run.

## Change

`web/console/src/components/useOverlay.ts`: while a sheet covers the page on a
small screen, the rest of the page gets `inert`, focus moves to the sheet's first
control (or the sheet), Escape closes it (unless a dialog opened from it is
open), and focus returns to what had it. Used by the sidebar drawer
(`max-width: 767px`) and the thread's changes panel (`max-width: 1023px`). Wide
screens are unchanged.

## Results

- RED with the original `Shell.tsx` and `ThreadView.tsx` (from the 10-20 backup,
  VM copy only): both phone tests failed; the wide-screen test passed.
- GREEN: the 3 tests in `pages.test.tsx` "sheets on a small screen (A20)";
  `npm run typecheck` passed.
- Full console suite: 180 passed, 10 failed. All 10 are native-provider
  projection tests (`native-threads.test.ts` 7, `pages.test.tsx` "native
  approvals and lifecycle" 3), failing the same way with the original components:
  their implementation was never written (C13).
