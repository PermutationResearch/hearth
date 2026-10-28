# HTML previews as static snapshots (R17 follow-up)

Status: steps 1 and 2 done (2026-10-28; records:
[sanitizer](../verification/render-snapshot-sanitizer-2026-10-28/README.md),
[no network](../verification/render-egress-2026-10-28/README.md)); steps 3
to 5 not started. Written 2026-10-28.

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

### 2. Publication (`threads/mod.rs::publish_render`)

1. Validate title, height and size as the schema does now.
2. Build the page: theme `<style>` from `renders.rs::BOOTSTRAP` with the
   `<script>` part removed, d3 inlined where asked, then the agent's HTML,
   then the measuring script.
3. Call the renderer. On error or timeout, return a tool error with the
   reason and store nothing.
4. Sanitize each snapshot (section 3).
5. In one transaction: insert into `thread_renders` (unchanged, keeps the
   agent's source) and one row per scheme into a new append-only table,
   then record `render.shown` with `{id, title, height, static: true}`.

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
- Without a snapshot (older pages): unchanged inert `text/plain`.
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
  theme changes.

### 6. Storage

New migration (next free number after checking every open branch; 0070 on
`slice-2/control-plane` today):

```sql
CREATE TABLE thread_render_snapshots (
    render_id  bigint NOT NULL REFERENCES thread_renders(id) ON DELETE RESTRICT,
    scheme     text   NOT NULL CHECK (scheme IN ('light', 'dark')),
    html       text   NOT NULL CHECK (octet_length(html) BETWEEN 1 AND 2097152),
    height     integer NOT NULL CHECK (height BETWEEN 80 AND 2000),
    renderer   text   NOT NULL,  -- Chromium version and sanitizer policy id
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (render_id, scheme)
);
```

Plus the same append-only and no-truncate triggers as `thread_renders`.
Snapshots can be larger than the source because d3 output is expanded SVG;
2 MiB each is the cap, enforced before insert as well.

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
3. Migration, publication and serving; P4, P5.
4. Console frame; P3, P6.
5. Docs.

## Risks

- **Chromium needs more than the unit allows** (user namespaces for its own
  sandbox, `/dev/shm`, fonts). Response: loosen only what the error names,
  and record each change with the reason. Never add an address family other
  than `AF_UNIX`. If it only runs with `--no-sandbox`, say so: the systemd
  unit is then the only process boundary around the page. **Happened on
  Ubuntu 26.04** (2026-10-28): open before deployment is to confirm the
  sandbox starts under the unit on NixOS, or to ship an AppArmor profile
  granting `userns` to Chromium on Ubuntu hosts.
- **Snapshots look wrong** (JS layout fixed at 728 px, colours from script).
  Response: two schemes are drawn; phone width scrolls inside the frame. If
  P6 shows real breakage, add a 360 px snapshot rather than bring scripts back.
- **ammonia drops SVG or `<style>`**. Response: html5ever allowlist walk, same
  P2 properties.

Abort and report if P1's red run cannot be made to show egress: the test
would then prove nothing.
