# Render snapshots: a phone drawing — 2026-10-28

Source: branch `feat/render-snapshots`, in the commit that adds this record.
It answers what P6 found in
[the console record](../render-snapshot-console-2026-10-28/README.md): at
phone width, script-laid charts kept their desktop geometry and reflowing
pages outgrew the frame. The plan's response (Risks, in
[the plan](../../plans/html-render-static-snapshots.md)) was a second
drawing at phone width.

## What changed

- **Two widths.** Every page is drawn at 728 px (the desktop's reply column)
  and 320 px, in both schemes: four drawings, two at a time.
  - 320 px fits a 360 px Android screen (a 328 px column) and a 375 px
    iPhone (343 px).
  - Two at a time, because `hearth-render.socket` takes four connections.
- **Storage.** Migration 0071 (unmerged, applied nowhere outside test
  databases) now keys snapshots by `(render_id, scheme, width)`, with
  `width IN (320, 728)`. The redaction store's key gains `width`.
- **The event.** `render.shown` carries
  `sizes: [{scheme, width, height}]`. `height` stays the page's taller
  desktop drawing.
- **Serving.** `GET /api/v1/renders/{id}` takes `width=728|320`, 728 by
  default; any other width is a 400.
- **The width is set on the page.** `page_for` adds
  `html { width: Npx }` before the page's scripts. Headless Chrome 156 on
  macOS lays out no narrower than 500 px, whatever `--window-size` asks; a
  probe at 320, 400 and 500 all gave `innerWidth=500`. So the first phone
  drawing came out 470 px wide. With the width on the page, content sized
  from its container lays out at the drawn width on any browser.
  - Scripts that read `window.innerWidth` still see the browser's width.
  - The tool description now says to size charts from the element drawn
    into, not `window.innerWidth` or a fixed 728.
- **The console frame** measures its own width (`ResizeObserver`) and shows
  the widest drawing that fits, or the narrowest when none does. Before it
  is measured, it shows the desktop's. It uses that drawing's height.

## Results (macOS)

| Check | Result | Log |
| --- | --- | --- |
| `renders`, as owner and as `hearth_app` | 9 + 9 passed | `logs/suite-renders*.log` |
| `migrations` | 9 passed | `logs/suite-migrations.log` |
| redaction stores (`the_scanner_knows_the_stores…`, `the_marker_lets_only…`) | 2 passed | `logs/suite-redaction-stores.log` |
| clippy `-D warnings`, `--all-targets` | clean | `logs/clippy.log` |
| `render_samples` (real Chrome, both widths) | passed | `logs/samples.log` |
| Playwright `static-render.spec.ts` (P3 + P6) | 10 passed | `logs/static-render-spec.log` |
| Vitest | 455 passed, 16 failed (all `embedded-wallet`; the review `node_modules` lacks `@privy-io`) | `logs/vitest-all.log` |
| tsc `-p e2e`; tsc main on the changed files | clean | — |

- **Fit is checked, not only looked at.** `render_samples` asserts each
  chart's last bar ends inside the width it was drawn at. That assertion
  caught the 470 px phone drawing before the width was set on the page.
- **Heights per drawing** (`samples/heights.json`):

  | Sample | 728 px | 320 px |
  | --- | --- | --- |
  | chart | 294 | 294 |
  | dashboard | 324 | 487 |
  | diagram | 193 | 88 |

## Screenshots

In `screens/`, light and dark. The desktop drawing is shown inline and full
screen; the phone drawing is shown inline at 375 px.

- **Phone, chart.** All five bars, axes and labels fit.
- **Phone, dashboard.** Tiles two by two and the whole table, at its own
  487 px.
- **Phone, diagram.** It fits, but its SVG uses a `viewBox` and scales down,
  so its text is small. That is how the page was written. Full screen shows
  it larger.
- **Desktop and full screen** are as in the console record.

Seen, not fixed: the theme gives links no colour, so they show in the
browser's default blue, which is poor on dark. Adding `a { color:
var(--accent) }` to the theme is a one-line follow-up.

## Red proofs

| Proof | Defect | Caught by |
| --- | --- | --- |
| `console-static-frame-fits-the-phone` (new) | the frame always shows the widest drawing | "the drawing that fits a phone" |
| `console-static-frame-grants-no-scripts` (patch regenerated) | `STATIC_SANDBOX` gains `allow-scripts` | the exact list of capabilities |
| `console-static-frame-follows-the-scheme` (patch regenerated) | the frame always asks for light | "the frame follows the reader's scheme" |

All three were green before their defect and red with it, and the file was
byte-identical afterwards (`logs/console-*.red.log`). The two console
patches were regenerated because `HtmlRenderFrame.tsx` changed. The three
step-3 Rust patches still apply. Their tests are unchanged, but they were
not re-run for this change.

## Not run, or open

- **Linux.** Chromium's minimum window width there, and these flags with
  `pkgs.chromium` or `chromium-headless-shell`, are untested. Setting the
  width on the page makes the drawing independent of it either way.
- **A live control plane and console**, and the full smoke.
- **Cost.** Publication now draws four times; two at a time, so about
  twice the old wall time. Not measured against the real renderer.
