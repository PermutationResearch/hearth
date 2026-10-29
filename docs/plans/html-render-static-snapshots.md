# HTML previews as static snapshots (R17 follow-up)

Status: steps 1 to 3 done (2026-10-28; records:
[sanitizer](../verification/render-snapshot-sanitizer-2026-10-28/README.md),
[no network](../verification/render-egress-2026-10-28/README.md),
[publication and serving](../verification/render-snapshot-publication-2026-10-28/README.md),
[console](../verification/render-snapshot-console-2026-10-28/README.md),
[phone drawing](../verification/render-snapshot-phone-2026-10-28/README.md));
step 5 (docs) done;
[Linux run](../verification/render-snapshot-linux-2026-10-28/README.md)
done (suites, Chromium's sandbox under the unit, drawings). Not merged or
deployed. Before deployment: a host AppArmor profile for its own Chromium
path, and a run of the full smoke, which exercises a live control plane
with the console. `scripts/smoke-visuals.sh` and `e2e/visuals.spec.ts` are
rewritten for snapshots (`--chromium-root`, `--chromium-sandbox`) but not
run: fcnest has no Node, Dex or release builds for it. Written 2026-10-28.

## Why

`html_render` was switched off on 2026-10-20. The 2026-10-18 market-readiness
review (`docs/reviews/market-readiness-2026-10-18.md:239`) showed that a page
running scripts under the render CSP and `sandbox="allow-scripts"` could still
create a WebRTC connection. CSP does not block WebRTC in Chrome, so
"network-free" could not be proved. Readiness R17 (`docs/releases/readiness.md:57`)
therefore refuses new pages and serves old ones as inert `text/plain`.

This plan brings previews back without running any agent script where the
reader can see it. Agent scripts run once, at publication, in a process that
has no network at the kernel level. The reader gets the finished page with
every script removed.

## What changes for the reader and the agent

- The reader sees the page drawn and themed, at its measured height, inline
  and full screen, as before 10-20.
- Interactivity that needs scripts is gone: hover tooltips, zoom, tabs driven
  by JS. CSS-only effects (`:hover`, `<details>`, CSS animation) still work.
- Links the reader clicks open in a new tab. Nothing else leaves the frame.
- The tool description says the page is drawn once and shown as a still
  page, so agents stop writing interactions that will not work.
- Pages published before this change stay inert source. Backfilling them is
  out of scope.

## Design

### 1. The renderer: a socket-activated unit with no network

`hearth-control` cannot run Chromium itself: its unit sets
`RestrictNamespaces=yes` and `MemoryDenyWriteExecute=yes`, and V8 needs both
off. A separate unit does the work.

- `hearth-render.socket`: `ListenStream=/run/hearth-render/render.sock`,
  `SocketGroup=hearth`, `SocketMode=0660`, `Accept=yes`.
- `hearth-render@.service`, one instance per connection:
  - `PrivateNetwork=yes`: the instance's network namespace has only a
    loopback device. This is the boundary the plan relies on.
  - `RestrictAddressFamilies=AF_UNIX`: `socket(AF_INET|AF_INET6|AF_NETLINK)`
    fails, so `RTCPeerConnection`, `fetch` and DNS fail at creation, not at
    send. Second boundary.
  - `IPAddressDeny=any`: third, in case either of the above is dropped by a
    later edit.
  - `DynamicUser=yes`, `ProtectSystem=strict`, `ProtectHome=yes`,
    `PrivateTmp=yes`, `PrivateDevices=yes`, `NoNewPrivileges=yes`,
    `MemoryMax=1G`, `TasksMax=256`, `RuntimeMaxSec=60` (two schemes at
    most 20 s each).
  - `StandardInput=socket`, `StandardOutput=socket`.
  - `ExecStart=` `hearth-render-page`, from its own crate
    (`crates/hearth-render`) rather than a `hearth-control` subcommand: it
    reads one request, runs Chromium, writes one reply, exits, and carries
    no database, key or HTTP code.
- Chromium runs with `--headless --dump-dom --virtual-time-budget=5000
  --window-size=728,2000 --user-data-dir=$TMPDIR/...` against a file in the
  instance's private `/tmp`. Virtual time lets `setTimeout`-driven drawing
  (d3 transitions) finish without waiting in real time.
- Each request is drawn twice, light then dark
  (`--blink-settings=preferredColorScheme=1` and `=0`; `--force-dark-mode`
  does not set `prefers-color-scheme` in headless Chromium 156), because
  pages that read CSS variables from script bake the colour into the DOM.
- Height: Hearth appends a script after the page's own that writes the content
  height to `data-hearth-height` on `<html>` after load and on each timer tick
  until the budget ends. The last value written is the measurement. The
  viewer needs no `postMessage`, which removes the old bridge for good.
- Wire format: one length-prefixed JSON request `{html, width, schemes}` and
  one reply `{"drawn": [{scheme, dom, height}]} | {"error": …}`. Requests over
  `MAX_HTML_BYTES` are refused before Chromium starts.

NixOS (`deploy/nixos/control.nix`) adds both units behind
`services.hearth.control.render.enable` and points the instance at
`pkgs.chromium` through `HEARTH_RENDER_CHROMIUM`. The plain systemd files in `deploy/systemd/` get the
same two units.

### 2. Publication (`threads/renders.rs::publish_render`)

`html_render` is offered only when the control plane has a renderer
(`[render] socket` in `control.toml`; NixOS sets it with `render.enable`).
Without one the tool stays unoffered, as the first trim left it, so no agent
is offered a tool that always fails.

1. Validate title and size. The agent no longer gives a height: the frame
   takes the measured one.
2. Build one page per scheme (`renders.rs::page_for`): that scheme's theme
   `<style>` only (its colours, `color-scheme`, no `prefers-color-scheme`
   block), d3 inlined where asked, then the agent's HTML. The renderer
   appends the measuring script.
3. Ask the renderer for each scheme at each width (728 px, the desktop's
   reply column, and 320 px, a phone's), one request each, two at a time.
   On error or timeout, return a tool error with the reason and store
   nothing. The page's width is set on it (`html { width }`), not left to
   the window: headless Chrome on macOS lays out no narrower than 500 px.
4. Sanitize each drawing (section 3); refuse a page whose snapshot is over
   2 MiB. The height is clamped to 80..=2000.
5. In one transaction: insert into `thread_renders` (unchanged, keeps the
   agent's source; its height is the taller drawing) and one row per scheme
   and width into `thread_render_snapshots`, then record `render.shown`
   with `{render, title, height, static: true, sizes: [{scheme, width,
   height}]}`.

A theme per scheme rather than one stylesheet with a dark media block: the
snapshot is shown in the scheme it was drawn in, so its CSS variables must
not follow the reader's browser preference instead.

### 3. Sanitizing the snapshot

The served page must contain no script, whatever the renderer returns.
An allowlist, not a denylist:

- Library: `ammonia` (html5ever based), in its own crate
  `crates/hearth-render-sanitize`. It keeps SVG in its namespace and keeps
  `<style>`, escaping text in an SVG `<style>`. The page is cleaned until a
  pass changes nothing, then re-parsed with html5ever and checked against
  the same lists without ammonia's code; anything found refuses the page.
- Keep: HTML structure and text elements, tables, `details/summary`,
  `<style>`, inline `style`, SVG shape, text, gradient, pattern, marker,
  clip and mask elements with their presentation attributes, `data:` images.
- Remove: `script`, `noscript`, `iframe`, `frame`, `object`, `embed`,
  `portal`, `form` and form controls, `base`, `link`, `meta` (all, which
  covers `http-equiv="refresh"`), `template`, SVG `foreignObject`,
  `animate`/`set`/`animateMotion` that target `href`, every `on*` attribute,
  `srcdoc`, `formaction`.
- Links: keep only `http:`/`https:` hrefs (HTML `href`, SVG `href` and
  `xlink:href`) and force `target="_blank" rel="noopener noreferrer"`. Any
  other href is dropped. This stops the frame navigating itself.
- Images and `use`: keep `data:` sources only.

### 4. Serving (`http.rs::show_render`, `renders.rs`)

- `GET /api/v1/renders/{id}?scheme=light|dark`: when a snapshot exists,
  serve it as `text/html` with
  `Content-Security-Policy: sandbox allow-popups allow-popups-to-escape-sandbox;
  default-src 'none'; script-src 'none'; style-src 'unsafe-inline';
  img-src data:; font-src data:; frame-ancestors 'self'`,
  plus the current `nosniff`, `no-referrer` and `no-store` headers.
- `scheme` defaults to `light` and `width` to 728; anything else is a 400.
- Without a snapshot (older pages): unchanged inert `text/plain`.
- A stored snapshot is checked again (`hearth_render_sanitize::violations`)
  each time it is served. One that fails (a hand edit, or a redaction that
  cut through markup) is served as the agent's source, inert, with a
  warning in the log.
- Authorization unchanged: `Action::ViewThread` on the render's thread.

Three layers keep scripts off the reader's side: the sanitizer, CSP
`script-src 'none'`, and the iframe sandbox without `allow-scripts`. Each
proof below removes one layer and shows the other two still hold, or shows
which one was load-bearing.

### 5. Console (`HtmlRenderFrame.tsx`, `threads.ts`)

- `render.shown` with `static: true` gets an iframe with
  `sandbox="allow-popups allow-popups-to-escape-sandbox"`,
  `src=/api/v1/renders/{id}?policy=static-v1&scheme={theme}` and the measured
  height. The "Historical HTML source" caption only shows for old pages.
- The scheme follows the console's theme, and the frame reloads when the
  theme changes. The frame measures its width and shows the widest drawing
  that fits (the phone's below 728 px), at that drawing's height.
- Done 2026-10-28. P6 found that `requestAnimationFrame` never advances
  under virtual time, so `page_for` now puts animation frames on timers
  before the page's scripts.

### 6. Storage

Migration 0071 (`0071_render_snapshots.sql`; 0070 is taken by
`feat/subagent-wake`'s `subagent_spawns`, not yet merged; the runner applies
a missing lower number later, so the gap is safe):

```sql
ALTER TABLE thread_renders ADD CONSTRAINT thread_renders_id_thread UNIQUE (id, thread_id);
CREATE TABLE thread_render_snapshots (
    render_id  bigint NOT NULL,
    scheme     text   NOT NULL CHECK (scheme IN ('light', 'dark')),
    width      integer NOT NULL CHECK (width IN (320, 728)),
    thread_id  uuid   NOT NULL,
    html       text   NOT NULL CHECK (octet_length(html) BETWEEN 1 AND 2097152),
    height     integer NOT NULL CHECK (height BETWEEN 80 AND 2000),
    policy     text   NOT NULL,  -- the sanitizer policy it passed
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (render_id, scheme, width),
    FOREIGN KEY (render_id, thread_id) REFERENCES thread_renders (id, thread_id)
);
```

- `thread_id` is there for redaction, which waits on a store's thread; the
  composite key keeps it the page's own.
- Append-only like `thread_renders`: DELETE and TRUNCATE refused, UPDATE
  only by `redact_stored()`. It is a redaction store (`redaction_stores`
  and `redaction::stores::STORES`), so erasure reaches the agent's text in
  a snapshot as it does in the source.
- `policy` records the sanitizer policy (`static-v1`). The Chromium
  version is not recorded: the reply does not carry it.
- Snapshots can be larger than the source because d3 output is expanded
  SVG; 2 MiB each is the cap, enforced before insert as well.

## Proofs

Each proof has a red run (the boundary removed, the test fails) and a green
run. They are recorded under `docs/verification/html-render-static-<date>/`.

| # | Claim | Green | Red |
|---|---|---|---|
| P1 | The renderer has no egress | Linux host, real unit. A hostile page tries `fetch`, XHR, WebSocket, `RTCPeerConnection` with a STUN server, `<img>`, CSS `url()`, `<link rel=preconnect>` and DNS prefetch, all aimed at a listener on the host's LAN address. `tcpdump` on every host interface and the listener log show nothing; the page's own error log in the DOM shows each call failing. | Same run with `PrivateNetwork`, `RestrictAddressFamilies` and `IPAddressDeny` removed from a copy of the unit: the listener receives the connection. Then each one restored alone, to show which of the three blocks which channel. |
| P2 | Snapshots carry no script or self-navigation | `proptest` over generated HTML+SVG with injected dangerous constructs (each item in section 3's Remove list, mixed case, namespaced, entity-encoded). Output contains none of them; sanitizing twice equals sanitizing once. A `fuzz/` target for the sanitizer, run for a stated time. | Delete one rule (e.g. `meta`) and watch the property fail with a shrunk case. |
| P3 | The reader's frame cannot run script even if a snapshot is hostile | Playwright: insert a snapshot with a `<script>` and an `onload` directly into the table (skipping the sanitizer), open the thread, assert no script ran (no side effect, no console output, CSP report in the console). | Serve it with `allow-scripts` and no CSP in a test build: the script runs. |
| P4 | Publication is all or nothing | Integration test with a fake renderer on a temp socket: renderer error or timeout leaves no `thread_renders` row and no event; success writes both snapshots and one `render.shown`. | Move the insert outside the transaction: the error case leaves a row. |
| P5 | Old pages are unchanged | Existing `tests/renders.rs` legacy cases still pass; a row with no snapshot is served `text/plain` with the old CSP. | n/a (regression guard). |
| P6 | It looks right | Screenshots light and dark of a d3 bar chart, a table dashboard and an SVG diagram, inline and full screen, desktop and phone width. | n/a |

Where they run: P1 needs Linux with systemd. Use fcnest, claimed by message
from any other session holding it first. P2, P4, P5 run there too as
`cargo test -p hearth-control`. P3 and P6 run with the console's Playwright
setup against that control plane.

## Docs to update when done

- `docs/releases/readiness.md` R17: new disposition, with P1 and P3 as
  evidence.
- `docs/plans/console-c2-chat.md` C2-D3 and `docs/BRIEFING.md` §4: static
  snapshots.
- `renders.rs` module comment and the `html_render` tool description.

## Order of work

1. Sanitizer, its property tests and fuzz target (P2). No other code
   depends on it, so it can land first.
2. The renderer crate and the two units; P1 on fcnest. Done: each of the
   three settings blocks every channel tried, and the red run shows all of
   them getting out. Chromium's own sandbox did not start on Ubuntu 26.04
   (AppArmor restricts user namespaces), so P1 ran with `--no-sandbox`.
3. Migration, publication and serving; P4, P5. Done 2026-10-28 on macOS
   with a stand-in renderer (the Linux renderer is P1's).
4. Console frame; P3, P6. Done 2026-10-28 on macOS (system Chrome, no
   stack). P6 showed the phone width broken; the phone drawing fixed it
   (see Risks).
5. Docs. Done 2026-10-28: readiness R17, BRIEFING, C2-D3, the first-trim
   note, implementation-completion and the systemd README.

## Risks

- **Chromium needs more than the unit allows** (user namespaces for its own
  sandbox, `/dev/shm`, fonts). Response: loosen only what the error names,
  and record each change with the reason. Never add an address family other
  than `AF_UNIX`. If it only runs with `--no-sandbox`, say so: the systemd
  unit is then the only process boundary around the page. **Happened on
  Ubuntu 26.04** (2026-10-28). **Answered** the same day: a one-binary
  AppArmor profile granting `userns` lets the sandbox start under the unit,
  with P1 still green and its red run still seeing egress
  ([Linux record](../verification/render-snapshot-linux-2026-10-28/README.md)).
  NixOS is not run.
- **Snapshots look wrong** (JS layout fixed at 728 px, colours from script).
  Response: two schemes are drawn; phone width scrolls inside the frame. If
  P6 shows real breakage, add a 360 px snapshot rather than bring scripts back.
  **Happened** (2026-10-28, P6). A d3 chart keeps its 728 px geometry and
  shows two of five bars at 343 px, and a CSS dashboard reflows taller
  than its frame. The frame's scrollbar is hidden. **Fixed** the same
  day with a 320 px drawing per scheme. Script-laid charts that read
  `window.innerWidth` instead of their element's width can still come out
  wrong, and the tool description says so.
- **ammonia drops SVG or `<style>`**. Response: html5ever allowlist walk, same
  P2 properties.

Abort and report if P1's red run cannot be made to show egress: the test
would then prove nothing.
