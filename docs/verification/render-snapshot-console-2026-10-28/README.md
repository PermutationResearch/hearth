# Render snapshots: the console frame (P3, P6) — 2026-10-28

Source: branch `feat/render-snapshots`, in the commit that adds this record.
This is step 4 of
[HTML previews as static snapshots](../../plans/html-render-static-snapshots.md),
proofs P3 and P6.

## What changed

- **`HtmlRenderFrame.tsx`**: a `render.shown` with `static: true` gets:
  - `src=/api/v1/renders/{id}?policy=static-v1&scheme=light|dark`, with the
    scheme following `prefers-color-scheme` (the console's own theme) and
    reloading when it changes;
  - `sandbox="allow-popups allow-popups-to-escape-sandbox"`;
  - the drawn height of that scheme;
  - no "Historical" caption.

  Older pages keep the inert frame (`sandbox=""`, `policy=inert-v1`).
- **`threads.ts`**: render items carry `static` and `heights`.
- **`renders.rs::page_for`**: puts animation frames on timers before the
  page's scripts. P6 found the cause: under the renderer's virtual time,
  `requestAnimationFrame` never advanced, so a d3 transition was stored at
  its first frame (bars 0.00001 px tall). The snapshot keeps no script, this
  one included.

## How it was run

- **Where.** macOS, with no stack: no control plane, Dex or host. The full
  smoke for this, `scripts/smoke-visuals.sh` with `e2e/visuals.spec.ts`,
  needs Linux and Firecracker. It already predates this branch: it still
  expects the 10-20 refusal message.
- **Browser.** System Google Chrome through the console's Playwright (the
  review copy of its `node_modules`). Nothing was downloaded.
- **`e2e/static-render.spec.ts`** serves the frame and the snapshot itself.
  It reads the sandbox from `HtmlRenderFrame.tsx` and the CSP from
  `renders.rs`, so it tests exactly what ships.
- **P6 samples.** Drawn with real Chrome through the path publication takes
  (`page_for`, `hearth_render::draw`, `hearth-render-sanitize`):
  `crates/hearth-control/tests/render_samples.rs`. It is an ignored test
  because it needs a browser, and it has no network isolation on the Mac;
  the samples make no requests. The output is in `samples/`.

## P3: a hostile snapshot in the reader's frame

The snapshot is as if the sanitizer had kept everything:
- a `<script>` that marks the page and calls `fetch`;
- `onerror` and `onload` handlers;
- a `javascript:` link and a nested `srcdoc` frame;
- a meta refresh, a stylesheet, an image and a CSS background;
- a form;
- a `target=_blank` link.

| Layers | Script ran | Requests | Link opens a tab |
| --- | --- | --- | --- |
| sandbox + CSP (as shipped) | no | none | yes |
| sandbox alone | no | stylesheet, image, CSS background (no fetch, form or refresh) | — |
| CSP alone, frame granting `allow-scripts` | no | none | — |
| neither (red) | **yes** | **fetch** | — |

So:
- **Scripts.** Either layer alone stops them: the frame's sandbox, or the
  CSP's own `sandbox` and `script-src 'none'`.
- **Loads.** The CSP is what stops loads, and the sanitizer stops them
  before that.
- **The red run** shows the spec can see a script run and reach the network.
- **Not covered.** A reader clicking a link with `target=_self` would
  navigate the frame itself. The sandbox allows that and the CSP has no
  directive for it. Only the sanitizer, which forces `target="_blank"` on
  every link, keeps it out.

## P6: drawn samples

Eighteen screenshots are in `screens/`. Each sample (a d3 bar chart with a
transition, a dashboard of tiles and a table, an SVG diagram) is shown in
light and dark at three sizes:
- inline at desktop width (`desktop-*`, a 728 px column);
- inline at phone width (`phone-*`, 343 px);
- full screen (`full-*`, a 78vh frame at 1280 px).

The spec checks that each snapshot has no script and, for the chart, that
the five bars are there at full height.

- **Desktop and full screen look right.** Each scheme's colours apply, the
  text uses the foreground colours, and the chart, tiles, table and diagram
  are as drawn.
- **The phone width does not work.** The plan named this risk; it is real:
  - Pages laid out by script keep their 728 px geometry, so the chart shows
    two of five bars (`phone-chart-*`).
  - Pages laid out by CSS reflow taller than the height measured at 728 px,
    and the frame cuts them off (`phone-dashboard-*`).
  - The theme hides the frame's scrollbar, so nothing shows that more is
    there. Full screen helps only for height.

  The plan's response is a second drawing at phone width (about 360 px) per
  scheme: four drawings a page instead of two, with the width in the
  snapshot table's key and the console choosing by width. Not done here.

## Tests and red proofs

- **Vitest**: 453 passed, 16 failed. All 16 are `embedded-wallet.test.tsx`,
  because the review copy lacks `@privy-io`; that is known and unrelated to
  this change. `render-frame` and `threads`: 21 of 21. Log:
  `logs/vitest-all.log`.
- **tsc**: `-p e2e` is clean. The main project has 16 errors, all in files
  this change does not touch (`TerminalPage`, `PrivyBridge`,
  `terminal-images`, a terminal test), from the same missing packages.
- **hearth-control**: `renders` `a_page_is_drawn_with_its_schemes_theme_…`
  passes and now also checks that the frames script comes before the
  page's scripts.

| Proof | Defect | Caught by |
| --- | --- | --- |
| `console-static-frame-grants-no-scripts` | `STATIC_SANDBOX` gains `allow-scripts` | the frame test's exact list of capabilities |
| `console-static-frame-follows-the-scheme` | the frame always asks for light | "the frame follows the reader's scheme" |
| frames on timers (record only, needs a browser) | `page_for` without the frames script | `render_samples`: Thursday's bar 0.00006 px tall (`logs/frames-on-timers.red.log`) |

Each was green before its defect, red with it, and every file was
byte-identical afterwards. The two console proofs have VM `check` scripts,
not replayed there.

## Not run, or open

- **Phone width** (above): a decision.
- **The console against a live control plane, Linux, and the full smoke.**
  `smoke-visuals.sh` and `visuals.spec.ts` still describe the 10-20
  refusal; they need rewriting for snapshots and a renderer in the smoke
  stack.
- **The flags with `pkgs.chromium`.** The frames shim was checked with
  Chrome on the Mac only; Debian's `chromium-headless-shell` (P1) was not
  rerun with it.
