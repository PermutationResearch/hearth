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

**C2-D6. The look: Zeron's tokens with T3 Code's web details** (added 2026-10-17 after your review: "how is this even near zeron / t3 code kinda of UI?").

The first pass copied T3's layout but not its visual language: warm greys, an orange accent on large buttons, text buttons and admin-style cards. Both apps were then read from source: Zeron in `external/company-os-desktop/crates/{theme,ui}`, T3 Code at `13aa882`. They share one system, and Hearth now uses it:
- **Colour:**
  - Zeron's resolved tokens. Dark: canvas `#060606`, shell (sidebar) `#0d0d0d`, card `#0e0e0e`, text `#e8e8ea`, muted `#a9a9ae`, hairlines white at 10% (strong 18%), hover white at 11%, accent `#8b7cf6`. Light: `#ffffff`, `#f3f3f5`, `#303035`, `#62626a`, black at 12%, black at 6%, `#5b43e8`.
  - Colour marks status only: working is the accent, an approval is amber, a failure is red. The send button is solid text-on-canvas; there is no orange chrome.
- **Type:** Geist and Geist Mono (Zeron's; OFL, bundled, so `font-src 'self'` holds).
  - 14/22 for replies and the composer; 13 medium for the sidebar and controls; 11–12 for meta.
  - Headings at 600: 19 / 16 / 15.
- **Shape:**
  - 8 px radius for controls and rows; 16 px for the user bubble; 10 px for code blocks.
  - 22 px for the composer, frosted with `backdrop-filter`, as both apps do.
- **Icons:** lucide (T3's set; ISC), at 1.75 stroke, near Zeron's Solar Linear. Icons replace text for new thread, send (round, arrow up), stop (round, square), copy, show code, expand, the changes panel, the menu and the account links. Every icon button keeps its accessible name.
- **Sidebar:**
  - 256 px. Brand and team switcher, then the workspace pages as 13 px icon rows.
  - "Threads" with a new-thread icon. Threads grouped by machine in 29 px rows: a status glyph (a pixel spinner while working, a dot when it waits or failed), the title, then the status word or a short time.
  - The account sits at the foot.
- **Timeline:**
  - Tool calls fold into Zeron's work summary ("Ran 2 commands · Edited 1 file · 1 failed"). Opened, each call is one row: an icon for its kind, a verb (Run, Read, Edit…), the detail, and its output on demand.
  - A completed turn ends quietly; a failed, stopped or cancelled one says so.
  - Changed files is T3's small card with "View changes".

**C2-D7. Visuals that look like your examples** (added 2026-10-17: "use those as examples", with seven screenshots).

The screenshots show a report with tables and diverging bars, a dark dashboard, a reply whose numeric table gets a chart beneath it, an SVG drawn in a card with Source and Copy, zoomable treemaps with stat tiles, stacked areas, heatmaps and scorecards. The last ones are T3 Code `html_render` pages. T3's source explains why they sit in the chat as if they were part of it: it shapes what the agent writes rather than decorating the frame.

- **Pages speak the app's language.**
  - The bootstrap defines T3's variable names, which models already use: `--background`, `--foreground`, `--muted`, `--muted-foreground`, `--card`, `--border`, `--accent`, `--success`, `--warning`, `--destructive`, `--chart-1` to `--chart-8`, `--radius`, `--font-sans` and `--font-mono`. The values are Hearth's own, light and dark.
  - A base stylesheet sets the page's background, colour and font from them.
  - The old `--hearth-*` names stay as aliases.
- **The page is part of the reply.**
  - The frame is borderless on the thread's background, its left edge on the reply text.
  - The tool description carries T3's layout guide: no outer card, border or banner title; fluid width; fixed chart heights; no `100vh`.
  - The full-screen button floats over the page's corner, as in the examples.
- **d3 without the network.** T3 pages load chart libraries from CDNs; Hearth pages cannot reach the network (C2-D3).
  - Hearth vendors d3 v7.9.0 (ISC, checked against npm's published integrity hash). A page that writes `<script src="hearth:d3"></script>` gets it inlined by the server; any other `src` stays blocked.
  - Treemaps, stacked areas and heatmaps like the examples are then ordinary d3.
- **Links** clicked in a page open in a new tab of the reader's browser (T3's open-link message). The page never navigates itself.
- **Numeric tables get a chart** (your second and third screenshots).
  - A Markdown table in a reply with at least two rows and a numeric measure gets a chart drawn under it by the console from the parsed cells. The table stays as the chart's table view.
  - Cells are read as numbers with units: durations (`7m 48s`, `120 ms`), bytes (`8.9 GB`), money (`$0.30`), percentages, scores (`12/12`), and counts with separators.
  - The form is chosen by local rules, after the method in the `dataviz` skill:
    - two columns of the same row-wise quantity, read as before and after → a change chart: log-factor bars around 1×, labelled −33%, 23× less, same;
    - one measure → bars;
    - two to four measures in one unit → grouped bars;
    - measures in mixed units → small multiples, one axis each, never two scales on one plot;
    - percentages summing to about 100 → a share bar;
    - an ordered first column (dates, versions) with four or more rows → a line;
    - scores out of a total → progress bars;
    - signed values → diverging bars;
    - identifiers, settings and single rows → no chart.
  - The screenshot's LLM "judge" is not built; the local guess alone decides.
  - The palette is the `dataviz` reference palette, validated on Hearth's surfaces: it passes every gate. In light mode three slots are below 3:1, so values are direct-labelled and the table stays beside the chart.
- **Pictures sit in a card** (your third screenshot): a header with the kind (`svg`, `mermaid`) on the left, and **Source**, **Copy** and **Expand** on the right.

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

## Evidence for C2-D6 (2026-10-17)

- **Specs:** written from source by two read-only agents: Zeron's theme seeds, sidebar, transcript, composer and icons; T3 Code's `index.css`, sidebar, WorkLog, composer and header. Zeron's own screenshot is behind a permission rule and was not opened.
- **Unit tests:** Vitest 117. New ones cover work summaries and work rows. The guard "no reply SVG inline" now allows only Hearth's own `aria-hidden` icons; it goes red when a reply's SVG is put into the page.
- **`tsc`:** clean, for the app and for the e2e specs.
- **Browser smokes on the final build**, with axe at phone (dark) and desktop (light):

  | Smoke | Checks | Playwright |
  |---|---|---|
  | visuals | 7/7 | 6/6 |
  | console | n/a | 4/4 |
  | groups | 16/16 | 3/3 |
  | teammates | 26/26 | 3/3 |
  | routines | 26/26 | 3/3 |
  | changes | 24/24 | 3/3 |
  | threads | 36/36 | n/a |
- **Dependencies added:**
  - `lucide-react` 1.50.0 (ISC);
  - `@fontsource-variable/geist` and `@fontsource-variable/geist-mono` 5.3.0 (OFL-1.1), bundled and served from Hearth's own origin.

## Evidence for C2-D7 (2026-10-17)

- **Source read:** T3 Code's `packages/shared/src/htmlRender.ts` and its `html_render` tool. The table charts and the picture card have no counterpart in T3's source; they are built from your screenshots and the `dataviz` skill's method.
- **Palette:** `validate_palette.js` passes on Hearth's surfaces, light `#ffffff` and dark `#060606`. In light mode three slots are below 3:1 contrast; the relief rule applies, met by direct value labels and the table above each chart.
- **Server:**
  - `tests/renders.rs`, 5 tests. The new one checks that d3 is inlined only for `<script src="hearth:d3"></script>` (either quote style), that other sources are left for the CSP to block, that the theme defines T3's variable names, and that links go to the console. It goes red when the inlining is removed.
  - Workspace: 563 passed, 0 failed. Clippy is clean.
- **Console:**
  - Vitest: 132 passed. They cover cell reading (including "5m" as minutes and "1.36M" as a million), the planner on your screenshot's table, the change labels (−33%, 23× less, +2%, same), unit panels, shares, progress, lines, diverging bars, and tables left alone. They also cover the picture card, and that links open only for http(s) from Hearth's own frame.
  - Red proofs:
    - a link from another window is ignored;
    - a non-http(s) link is refused;
    - a +2% change adds no empty ×10 side.
  - `tsc` is clean.
- **Browser smokes:**
  - On the final build, `smoke-visuals.sh`: 9/9 checks, Playwright 8/8 at phone and desktop.
    - d3 drew the page's bars.
    - The frame has no border.
    - The page sees `--chart-1`.
    - A link in the page opened a new tab while the page stayed.
    - Your screenshot's table got its change chart, with axe passing.
  - On the build just before the axis tweak (which touches only the change chart's axis):
    - console Playwright 4/4;
    - groups 16/16 + 3/3;
    - teammates 26/26 + 3/3;
    - routines 26/26 + 3/3;
    - changes 24/24 + 3/3;
    - threads 36/36.
- **Not built:**
  - the screenshot's LLM "judge" for table charts;
  - heatmap, scatter and multiples-by-row forms;
  - a headless `html_preview`.
