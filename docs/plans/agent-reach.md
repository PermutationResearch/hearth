# Agent reach: guest egress, real attachments, a watchable browser, published approvals

**Status:** spec, 2026-11-02. The owner fixed the order: egress first, then
permanent hosting, then an MCP card inside the chat app, then recipes. The
browser (item 6) is mostly wiring, because the desktop driver, its tools and
the live view already exist
([as built](in-machine-desktop.md#as-built-phase-1-2026-10-31)); attachments
and the browser wait behind the items above them.

Every "today" claim below was read from source on 2026-11-02: commit `96164af`
plus uncommitted working-tree changes, which is what an implementer will find.
Line numbers are of that working tree.

## Why

A thread's agent can read and edit files, run commands, drive a Linux desktop
and publish a page. It cannot reach the internet, cannot receive a file a
person drops into the conversation, and cannot show a person the browser
window it is using. The first blocks the third: Chrome with no network is a
blank window. Attachments and screenshots also need one gap closed in the
model path — a message today carries text only.

## What the code does today

| Area | Fact | Where |
|---|---|---|
| Guest network | Each machine has one `/30` from `172.30.0.0/16`: `.1` host, `.2` guest. The host brings the TAP up with its own address only. | `crates/hearth-host/src/net.rs:8,54-60`, `host/network.rs:22-25` |
| Guest network | The per-TAP nftables table drops every forwarded packet in both directions and accepts only the host's SSH and its replies. No NAT, no forwarding, by design. | `crates/hearth-host/src/host/network.rs:88-120` |
| Guest network | The guest derives its own address from its MAC, has no DHCP, **no default route and no resolver**. The firewall is off because the host owns filtering. | `images/nixos/guest.nix:42-80` |
| Attachments | The composer's file button mentions a path from the latest changed-file snapshot. "Nothing is attached: the agent reads the file with the thread's own account." There is no upload endpoint, table or byte storage anywhere in the control plane. | `web/console/src/harness/FilePicker.tsx:1-11`, `Composer.tsx:153` |
| Images to the model | A transcript message's content is a plain `String`; the Anthropic encoder emits text, thinking and tool blocks only. No image block is built for any provider. | `crates/agent/provider-http/src/anthropic.rs:118-170` |
| Desktop | A desktop (`Xvnc` + openbox + AT-SPI) starts per machine, as the person. The driver can act on accessibility elements, press keys and **take a screenshot**, but no tool exposes the screenshot. | `crates/hearth-desktop/src/main.rs:29,203`, `tools/desktop.rs` |
| Desktop | The console shows a live **view-only** VNC picture; key and pointer messages are dropped by the relay. Take-over is not built. Raw encoding is about 4 MB per full frame. | `docs/plans/in-machine-desktop.md` phase 3 |
| Approvals | Two modes, `auto` and `ask`. Outside calls always wait; in `ask` a call that changes something waits, except the three task-graph tools and a `bash` command proved read-only. Team rules are `deny`/`ask`/`allow` on a tool name and, for `bash` only, an argv prefix. | `crates/hearth-control/src/tools.rs:1030-1075`, `approval_rules.rs:1-26` |

## Order and slices

Sequence is the owner's order. Section numbers below are stable identifiers, so
a slice listed as §3 keeps that name even when its turn moves.

| Seq | Work | Where | Depends on |
|---|---|---|---|
| 1 | **Guest egress** — proxy, TAP filter, route, resolver, request log. **Next PR.** | [guest egress](guest-egress.md) | — |
| 2 | **Permanent hosting** — a published route with a chosen name, automatic TLS and revocation; the preview stays the default | [permanent hosting](permanent-hosting.md) | 1 |
| 3 | **MCP cards** — a person-bound MCP server and one `ui://` card inside the chat app | [MCP cards](mcp-cards.md) | 1, 2 (live link only) |
| 4 | **Router and Workers** — a shell-less Router, one trigger source (GitHub PR comments), thread subscriptions, a watchdog, recall by ID | [router and workers](router-workers.md) | the in-flight GitHub trigger |
| 5 | **Recipes** — ten tested files (size, install, port, checkpoint-then-upgrade) that CI exercises and a page is generated from | this page | 1, 2 |
| 6 | **Published approval defaults**, with an anti-drift test | §4 | — |
| 7 | **Attachments** — upload, storage, materialize, prompt | §2 | P for the image case |
| 8 | **The browser** — Chromium, screenshots, coordinate click, submit gate, take-over | §3 (3a–3d) | 1, P |
| — | **Images in the model path** — the prerequisite for a screenshot or an attached image reaching the model | §P | — |

Nothing here reopens phase 1–3 of the desktop plan. §3 adds to them.

The owner put the first three ahead of everything else, and words them as the
product claim: a person runs the software they choose, with the models they
choose, and can undo the day an upgrade broke it. Guest egress, the card and
the router have their own documents; §1 below keeps the egress summary for this
table. Router and Workers took sequence 4 on 2026-11-03; recipes, approvals,
attachments and the browser moved down one place, and nothing about their
content changed.

## P. Images reach the model

Needed by the attachment preview (a person's image the agent must look at) and
by the screenshot loop. Both are blocked without it.

- `transcript::Message` gains a bounded `images: Vec<Image>` (`media_type`,
  `bytes`, `sha256`, at most 2 per message, at most 4 MiB each, PNG/JPEG/WebP
  only). The text stays `content`.
- Anthropic: `{"type":"image","source":{"type":"base64","media_type":…,"data":…}}`
  before the text block. OpenAI-compatible chat: a `user` message with
  `{"type":"image_url","image_url":{"url":"data:…;base64,…"}}`. Responses: an
  `input_image` part. A route that cannot carry images is told so once, in the
  tool result, rather than silently dropping one.
- A tool result that carries an image (P + 3b) is encoded as an image block
  inside the `tool_result` on Anthropic, and as a following `user` message on
  routes whose tool messages are text-only.
- Images are not stored in the journal. A message references attachment rows by
  id; a tool result references the screenshot's `sha256` and its bytes travel
  with the run only.

**Acceptance:** one test per codec asserting the wire JSON for a message with
two images and a tool result with one; a test that an image over the cap is a
visible error, not a dropped block. A live call to one Anthropic and one
OpenAI-compatible route returning the colour in a 4×4 PNG.

## 1. Outbound network for guests

**Specified in [guest egress](guest-egress.md).** An explicit per-machine
HTTP(S) proxy in a separate root process, allowlist by host name, TLS
untouched, DNS resolved and pinned by the proxy, one log line per request
ingested into `egress_requests`. No packet forwarding and no NAT: the TAP's
forward chain keeps dropping in both directions, so a guest reaches exactly
two host ports — the proxy and the resolver.

What the guest gets, once that lands: a default route, a resolver, and proxy
environment and browser policy so `apt`, `nix`, `cargo`, `npm`, `pip` and
`git` work without the agent configuring anything.

Permanent hosting is the slice after it, and has its own document:
[permanent hosting](permanent-hosting.md). A stored route, a chosen name,
automatic TLS and revocation — a new `publish_port` tool, with today's
60-minute `expose_port` preview left as the default for "look at my dev
server".

## 2. Real attachments in chat

**Decision, recommended:** bytes in PostgreSQL (`bytea`), a pointer and hash in
the journal, and the file materialized into the workspace where the agent and
the person share it.

### Choices the owner may want to change

| ID | Choice | Recommended |
|---|---|---|
| A-1 | Where the bytes live | Postgres, ≤ 25 MiB per file, ≤ 5 per message. It survives a machine restore, needs no new host RPC, and is covered by the database dump. The alternative — files on the host pool with a pointer — adds a store and an RPC for the same guarantee. |
| A-2 | Where the file appears | `<workdir>/.hearth/attachments/<message_seq>/<name>`, mode 0600, written as the starter over the existing machine command path, verified by `sha256sum`. |
| A-3 | Media policy | PNG, JPEG, WebP, GIF (inline), plus text, Markdown, JSON, CSV, PDF (download-only). Anything else refused at the boundary. No archive extraction, no scanning. |
| A-4 | Redaction | `name` and `media_type` are scrubable text columns; the bytes are not. A redaction cannot rewrite or delete an attachment row, exactly as it cannot rewrite a machine's disk. Said in the commit and in the operator page. |

### Build

- Migration (next free, `0086`+): `thread_attachments(id bigint identity,
  thread_id uuid, message_seq bigint null, name text, media_type text,
  bytes bytea, sha256 bytea, size integer, uploader uuid, created_at)`,
  `octet_length(bytes) BETWEEN 1 AND 26214400`, append-only triggers and a
  `redaction_stores` row with `{name, media_type}` — the same shape as
  `thread_render_snapshots` (`0071`).
- `POST /api/v1/threads/{id}/attachments`: raw body, `Content-Type`, name in a
  query parameter, editor of the thread only. Returns
  `{id, name, media_type, size, sha256}`. Refuses over-cap and disallowed types
  with a message a person can act on.
- `POST …/messages` accepts `attachments: [id]`. The `user.message` payload
  grows `attachments: [{id, name, media_type, size, sha256, path}]` — metadata
  only, never bytes — so the journal, the model view and the console all read
  one record.
- Materialize before the run starts: `base64 -d` through the existing exec
  path, `install -m 0600`, then `sha256sum` and compare. On any run whose
  message has attachments, re-check by hash and write again if the file is
  missing (a restore to a checkpoint before the message is the normal case).
- The prompt line per attachment is bounded: path, media type, size, and "this
  is the file the person sent". Images additionally go as blocks (P).
- Console: the composer gets a real attach button beside `FilePicker` (which
  keeps its job of mentioning a path). Upload with a progress state; a failed
  upload leaves the text intact. In the message, images render above the text
  from `GET …/attachments/{id}` — authorized, `Content-Disposition: inline`
  only for the four image types, `X-Content-Type-Options: nosniff`, and never
  HTML or SVG inline. Other types are chips with size and a download link.
- The Files tab is untouched; this is message content, not a file browser.

### Acceptance

- Drop a 3 MB PNG in the composer, send, and see it above the message. In the
  same thread, `read_file` on the printed path returns the same bytes, and
  `sha256sum` in the guest matches the journal's hash.
- Send a `.txt`; the agent quotes its first line without any tool being asked
  to fetch it.
- Send a 30 MB file: refused at the endpoint, nothing journaled, no orphan row.
- Restore the machine to a checkpoint taken before the message, then send a new
  message: the older attachment is written again before the run and its hash
  matches.
- A viewer of the thread gets the image; someone outside the team gets 404.
- `GET …/attachments/{id}` on a text attachment carries
  `Content-Disposition: attachment`.

## 3. A browser the person can watch

The desktop, the driver and the view-only live view already exist. What is
missing is Chrome, a way for the agent to *see* the screen, a way to click a
point, a gate on submitting, and take-over.

### Build

**3a — Chromium.** Add `pkgs.chromium` to the desktop image and open
`desktop_act launch command: ["chromium","--no-first-run","--disable-dev-shm-usage","--app=about:blank"]`
as a normal window. It needs no new tool. The proxy policy from 1a applies, so
Chrome can load a page the allowlist permits. Site data lives in the person's
`~/.config`, in the machine's own volume — no host bridging, no shared profile.

**3b — the agent sees the screen.** `desktop_look` gains
`what: "shot"`: the driver's existing `screenshot` PNG, at most one per call,
capped at 1280×800, returned as an image result (P). `Replay::Safe`,
`Class::Inside`, no change. The tool description says to prefer `snapshot` and
`find` — structure is cheaper and exact — and to use `shot` when the page draws
what the tree does not describe (canvas, maps, charts, PDF viewers).

**3c — clicking a point, and submitting.** Two rules, both enforced before the
driver runs:

- `desktop_act click_at x,y from_shot <ref>`: for a page with no usable tree.
  `Class::Outside`, so it waits for a person in every mode; the approval card
  shows the screenshot it was decided from, with the point marked.
- Submitting and signing in wait in every mode, through a dedicated
  `desktop_submit` tool (`Class::Outside`). `desktop_act` refuses `press
  Return`/`Enter` and clicks on an element the driver reports as a form submit
  control or as inside a password field, and tells the model to call
  `desktop_submit` with the element reference. The driver already refuses to
  read password text (`snapshot.rs:164`); it gains `form: true` / `secret: true`
  flags per element from the accessibility tree's role and ancestry.
- **Stated limit:** this is a heuristic. A site that submits from an ordinary
  button, or a canvas-only sign-in, can pass the gate; `click_at` always waits,
  so the escape hatch is still a person's decision. No claim of a security
  boundary is made, matching `approval_rules.rs:20-26`.

**3d — take-over.** The relay currently drops key and pointer messages. Add a
`desktop.control` ownership row (thread, person, taken at, last input) in
Postgres and the journal; while a person holds control, `desktop_act` waits
behind it and the relay forwards input; 60 s of no input, or an explicit
release, hands control back. The view stays the same RFB stream. This is the
one slice here that is genuinely new work on the view path, and it is the only
one that can slip without blocking anything else.

### Acceptance

- With the allowlist open to one site: `desktop_act launch chromium` then
  `desktop_look what=windows` names the window; `what=shot` returns a PNG whose
  size is within the cap and whose bytes differ from the previous shot after a
  `click_at`.
- On a real page, the agent reads a heading from `snapshot` and answers a
  question about it without a screenshot (cost check), then takes one shot to
  read a rendered chart.
- `desktop_act press Return` inside a form is refused with a message naming
  `desktop_submit`; `desktop_submit` in `auto` mode waits for a person, and the
  approval card names the element.
- `click_at` in `auto` mode waits; denying it touches nothing.
- Take-over: a person's keystroke reaches the page, the agent's concurrent
  `desktop_act` waits, and 60 s idle returns control. Journaled both ways.

## 4. Published approval defaults

One page, `docs/operations/approvals.md`, for people who run Hearth:

- Per mode (`auto`, `ask`), per class (`inside`, `outside`), per tool: runs
  now, or waits. Read-only `bash` in `ask` is the one nuance, with the exact
  rule quoted from `read_only::command`.
- What a team rule can do on top: `deny` refuses in every mode and nobody can
  approve it; `ask` holds in every mode; `allow` only matters in `ask`. The
  order of `decide` in five lines. The statement that a deny rule is a guard
  against mistakes, not a security boundary, because a script or another
  interpreter can get around it.
- What always waits, in every mode: outside calls, `desktop_submit`,
  `desktop_act click_at`, anything a team `ask` rule names.
- One table row per tool, generated from a `tools::published_approvals()`
  function that the docs table mirrors; a test parses the markdown table and
  fails when a tool is added, renamed, reclassed or its `changes` flag flips.
  This is the only new test the page needs.

**Acceptance:** the test fails after adding a tool to `builtin()` without
touching the page, and passes once the row is added. A reader can answer "does
`edit_file` wait in `ask`?" and "can I approve a denied call?" from the page
alone.

## Verification

Each slice lands with its own acceptance above, run for real: a guest with the
proxy, a machine with an attachment, a desktop with Chrome. Nothing here is
proved by a unit test that only mirrors the code. The egress slice needs the
Linux host with KVM and nftables (macOS cannot run the TAP path); the
attachment slice runs on the normal test stack; the desktop slices run on
`hearthtest` as the existing desktop checks do.

## Not in scope

Serving the person's own files to a thread from their laptop; a general file
browser in the conversation; team-level allowlist self-service; TLS
interception; archives and scanning; a second desktop per thread; non-HTTP
egress (SSH, SMTP, arbitrary UDP); and any promise that the submit gate cannot
be worked around.
