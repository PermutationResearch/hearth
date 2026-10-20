# C13: native provider views in the console (2026-10-20)

Platform: aarch64 `fcnest`, Vitest + Testing Library on jsdom, Rust tests on
Postgres 16, through `scripts/lima-dev.sh`. No real native provider ran.

## Before

Codex had written the console tests for native threads on 10-18
(`tests/native-threads.test.ts` 7, `pages.test.tsx` "native approvals and
lifecycle" 3) without their implementation: all 10 failed. The backend had the
permission service functions but no HTTP routes.

## Change

- Routes: `GET /api/v1/threads/{id}/provider-permissions` (ViewThread),
  `POST …/{permission}/approve|deny` (`decide_permission`: thread starter only,
  current session, first decision wins). `tests/native_permission_routes.rs`:
  viewers list, unknown requests 404, malformed ids refused.
- `threads.ts` projection: `native-tool`, `native-status`, `native-permission`
  items; only the current session (newest epoch) counts, older starts are
  fenced, each provider event id once, reported tool states never regress
  from terminal, nothing native after Hearth ended the turn except cleanup facts.
- Thread view: "Native approval needed" panel from the durable record (exact
  request input, once-only options), enabled only for the starter, for the
  current session, after the live journal reaches the thread's `last_seq`;
  decisions use a body-less POST to their own route; afterwards "Allow
  recorded; native delivery is not confirmed." Journal lines say "not verified
  by Hearth" / "Awaiting Hearth verification".

## Results

- Console: 190/190 (all 10 native tests now pass), `npm run typecheck` clean,
  production build passes (existing >500 kB chunk warning).
- Rust: `native_permission_routes` 1/1.
- Not done: real-browser and real native-provider runs (C08/C09).
