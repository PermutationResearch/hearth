# Console C2: a chat-first workspace, modelled on T3 Code — plan

Status: **built 2026-10-17, at your request** ("you haven't built the frontend like we wish and really look how t3 code make visuals in chat and have it done"). Evidence is at the end.

It answers your frontend note: "a clean control surface (web/desktop/mobile) that lets you start threads, review diffs, manage worktrees, and drive agents without living in raw terminals … T3-style … keep it thin."

Studied: T3 Code (`pingdotgg/t3code`, MIT, commit `13aa882`), read from source, not from summaries. The study notes are in the session scratchpad.

## What T3 Code does that Hearth lacks

- **A chat workspace, not admin pages.**
  - A sidebar of threads grouped by project, with a status pill each (Pending Approval amber, Working sky and pulsing, Completed emerald).
  - A centred timeline at most 46rem wide: user messages are right-aligned bubbles, assistant replies are Markdown on the page with no bubble, and tool calls fold into one "work" row.
  - A rounded composer pinned at the bottom. A pending approval takes the composer's place (Decline / Approve).
  - A right panel for the diff. On phones the sidebar and panel become sheets.
- **Visuals in chat:**
  - Markdown through `react-markdown` + `remark-gfm`;
  - code highlighted by Shiki, with a copy button;
  - tables that scroll;
  - Mermaid, rendered once the reply is done, with a show-code toggle and an expand view;
  - and its main visual, **`html_render`**. The agent publishes a self-contained HTML page (a chart, table, diagram, mockup). The chat shows it inline in a sandboxed iframe served from the app's own origin, fitted to the page's height, with a full-screen view.

## Decisions

**C2-D1. One workspace shell.**
- `GET /api/v1/teams/{team}/threads` feeds the sidebar: top-level threads on the machines the person may see (as the machine list shows them), newest first, the latest 200. The sidebar remembers the team last chosen; a thread shows its own team's.
- A left sidebar holds:
  - the team switcher and New thread;
  - the team's threads grouped by machine, each with a status pill;
  - teammates, the inbox, and the admin pages (machines, teams, papercuts, audit, security, SSH keys).
- The main column shows a thread (header, timeline, composer) or a page. The right panel shows a thread's changes.
- Below 768px the sidebar is a drawer behind a menu button, and the right panel a full-width sheet.
- The navigation landmarks keep their names (Workspace, Account), so the console's other routes and checks still hold.

**C2-D2. Replies are Markdown; code is highlighted off the page's thread.**
- `react-markdown` + `remark-gfm` (MIT), with raw HTML shown as text, never parsed. react-markdown does this itself when there is no `rehype-raw` and no `skipHtml`; a test holds it.
- Links open in a new tab with `rel="noreferrer noopener"`. Images in a reply are not loaded; each becomes a link.
- Shiki (MIT) highlights code in a Web Worker with its JavaScript regex engine.
  - T3 uses Shiki's WebAssembly engine, which would need `'wasm-unsafe-eval'` in the CSP.
  - The JavaScript engine can backtrack badly on hostile input. Hearth runs it in a worker and stops it after 2 s, falling back to plain text.
- Tokens are rendered as React spans with colour props. Those go through the CSSOM, which Hearth's `style-src 'self'` allows; Shiki's HTML with `style="…"` attributes would be blocked.
- Code blocks get a language label and a copy button. Tables scroll inside a focusable region.

**C2-D3. `html_render`: agents show pages, sandboxed and network-free.**
- **The tool.** `html_render {title, html, height}` stores the page (at most 512 KB) with the thread, and records a `render.shown` event. The agent is told to put the page first and not to restate it, as T3 tells its agents.
  - Its class is inside (T-D4): it writes only Hearth's own records.
- **Serving.** `GET /api/v1/renders/{id}` needs viewer on the thread's machine. It serves the page with `Content-Security-Policy: sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; frame-ancestors 'self'`.
  - A page may run its own scripts, in an opaque origin, with no cookies, storage or API.
  - It **cannot reach the network**. That is stricter than T3, which allows CDN scripts; a model-written page can neither exfiltrate nor phone home.
- **Bootstrap.** Hearth injects a small script that reports the page's height, plus the console's colours as CSS variables.
- **In the chat.** An `<iframe sandbox="allow-scripts">` (never `allow-same-origin`) is sized from the reported height, clamped to 80–2000 px, with a full-screen view.
- **Not built:** `html_preview`, T3's headless-Chrome screenshot of the page for the agent. It would need a browser on the control plane.

**C2-D4. Streaming renders finished blocks.**
- Like T3's default "show finished paragraphs" mode, a streaming reply renders its completed paragraphs, lists, tables, headings and closed fences as Markdown.
- The block being written is shown as plain text (code in a plain box), so half-written Markdown never flickers through a table or list, and the reader still sees the words arrive. It is rendered once it ends.
- An unfinished SVG or Mermaid fence counts as finished: its picture keeps growing as it is written (T-D17).
- Mermaid stays on Pele, which is in its own worker. T3's pieces are added: a Show code / Show diagram toggle, copy, and an expand view.

**C2-D5. The timeline and composer.**
- Tool calls fold into one work row per run (already so). The live call is marked in the working colour; while the agent works with nothing to show yet, "Working…" shows a pulsing dot (only the dot: fading text would dip below AA contrast).
- A turn that changed files ends with a "Changed files" row that opens the right panel. The panel is closed by default, as T3's is; it opens from that row or the header's Changes button, and its state is in the address (`?changes=1`).
- The composer is a textarea: Enter sends, Shift+Enter makes a new line, and Stop cancels the turn. `@` suggests teammates. A pending approval replaces the composer body.
- The home page is a composer ("What should your agents work on?") with pickers for the machine (those the person can steer), the mode and the model (`GET /api/v1/models`), and the working directory and check command folded under it.
- Follow-the-end scrolling, with a "Scroll to end" pill when you have scrolled up.

## Not in this plan

- T3's rich editor (TipTap), attachments, slash commands, the model fan-out and the terminal drawer.
- Virtualised timelines. Threads here are short; revisit if they are not.
- `@pierre/diffs` (Apache-2.0). The existing diff view moves into the panel instead.

## Evidence (2026-10-17)

Run in the Lima VM (`fcnest`) against real Firecracker guests, Dex, Postgres and a scripted model.

- **Server:**
  - `tests/renders.rs`, 4 tests: a page is shown, stored and served with the sandbox CSP and the bootstrap; a viewer may load it, a member without the machine may not. Too big or too tall is refused. The models list. The sidebar's thread list follows machine visibility and leaves out subagents.
  - Workspace: 562 passed, 0 failed, 71 suites. `cargo clippy --workspace --all-targets -- -D warnings` is clean.
- **Console:**
  - Vitest: 115 passed. New tests cover streaming splits, Markdown, Shiki tokens and its 2 s stop, the render frame, the pills, and the chat (approval in the composer's place, Enter/Shift+Enter, @ suggestions, Stop, a viewer's view, the rendered page, Changed files, the panel). They also cover the sidebar and the home composer.
  - `tsc` is clean, for the app and for the e2e specs.
- **Red proofs**: every guard below fails without its fix.
  - The sidebar keeps subagents out (Rust).
  - The frame never gets `allow-same-origin`, and it reads heights only from its own frame's window.
  - Raw HTML stays visible as text; checked against `skipHtml`, which drops it.
  - The highlighter's worker is stopped after 2 s.
  - A waiting call takes the composer's place.
  - Markdown overrides are stable across renders. The existing streaming-picture test caught this bug before the fix.
  - The frame fits its page. The first bootstrap measured the root's `scrollHeight`, which is never smaller than the frame, so the frame never shrank: 596 px for a page about 230 px tall. The browser test failed on phone and desktop with the old measure.
- **Browser smokes**, at phone (dark) and desktop (light), with axe and a check for sideways scroll:
  - `smoke-visuals.sh`: 7/7 checks, Playwright 6/6. This includes `html_render`: the page's script ran, its `fetch` out was blocked and no response came back for it, it had no storage, the frame shrank to the page, and the full-screen view worked.
  - `smoke-console.sh`: Playwright 4/4. Bob approved from the approval panel.
  - On the final build: `smoke-groups.sh` 16/16 + Playwright 3/3, `smoke-teammates.sh` 26/26 + 3/3, `smoke-routines.sh` 26/26 + 3/3, `smoke-changes.sh` 24/24 + 3/3 (NixOS guest; the Changes panel opened from the timeline's Changed files row).
  - `smoke-threads.sh`: 36/36, on the build before the last fixes (they touch only the console's links, the sidebar's refresh and the frame's height measure).
- **Caught on the way:**
  - axe flagged an accent-coloured link on the page background (below AA). Links on the home page and in the chat now use the text colour.
  - The sidebar showed "Working" on a finished thread until its next poll. It now refreshes when the open thread's state changes.
