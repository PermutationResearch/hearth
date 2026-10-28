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

**C2-D3. `html_render`: agents show pages, drawn once with no network and shown as still snapshots.**
- **History.** As first built, a page ran its own scripts in the reader's frame (`sandbox allow-scripts`, network blocked by CSP). The 2026-10-18 review showed WebRTC gets past CSP. So on 2026-10-20 new pages were refused and old ones served as inert text (readiness R17). On 2026-10-28 the tool was unoffered (first trim).
- **Now** ([plan](html-render-static-snapshots.md); branch `feat/render-snapshots`, not merged):
  - **The tool.** `html_render {title, html}` (at most 512 KB) is offered only where the control plane has a renderer (`[render] socket`). The agent is told the page is drawn once and shown still, at 728 and 320 px, and not to restate it. Its class is inside (T-D4).
  - **Drawing.** `hearth-render@.service` runs headless Chromium in a unit with no network (`PrivateNetwork`, `RestrictAddressFamilies=AF_UNIX`, `IPAddressDeny=any`).
    - Each page is drawn in light and dark at both widths, with the console's colours as CSS variables and d3 inlined where asked.
    - Animation frames run on timers, so transitions finish.
    - Each drawing is cleaned of every script by an allowlist (`hearth-render-sanitize`).
    - The page, its four snapshots and `render.shown` are kept in one transaction, or nothing is kept.
  - **Serving.** `GET /api/v1/renders/{id}?scheme=&width=` needs viewer on the thread's machine. It returns the snapshot, checked again on each read, as `text/html` under `sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; frame-ancestors 'self'`. Older pages stay inert text.
  - **In the chat.** The frame (`sandbox="allow-popups allow-popups-to-escape-sandbox"`) shows the snapshot of the reader's scheme at the widest drawn width that fits, at its drawn height (80–2000 px), with a full-screen view. Links open in a new tab; nothing else leaves the frame. There is no postMessage bridge.
  - **Lost:** interactivity that needs scripts (tooltips, zoom, tabs driven by JS). CSS `:hover` and `<details>` still work.
- **Not built:** `html_preview`, T3's screenshot of the page for the agent.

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

## Thread interface improvements (2026-10-18)

The user explicitly authorized implementation and local verification before the account-cutover real-stack proof. That separate Ubuntu/NixOS functional gate has now passed; see the [account-cutover report](../experiments/account-cutover-verification-2026-10-18/README.md). **No commit, push or release is authorized.** Earlier evidence below predates starter-only steering, so its cross-person approval example is no longer the supported contract; current desktop/phone console acceptance uses starter-only approval.

- **Find:** the pane's Find button or Ctrl/Cmd+F searches messages and tool arguments/output, including stored history replayed through the existing authorized event stream and the live reply. Counts are matching entries, not word occurrences. Enter/Shift+Enter jump forward/back; tool output disclosures open at a match. Incomplete replay, reconnect failures and malformed events are explicit; there is no separate archive-search endpoint.
- **Changes:** keep the existing captured snapshot and file list. Selecting a file parses only its patch, in a worker; one parser runs per visible review pane, at most two across the workspace. Previous/Next focus the selected patch. Errors and retry are per file; missing/untracked patches, binary files and truncation are explicit. This does not read arbitrary guest paths or promise complete review of a truncated snapshot.
- **Threads:** open-thread navigation keeps per-thread drafts in memory, scoped to the signed-in person. At most two threads render and subscribe simultaneously, with independent scrolling and authority checks. The compare selection is in `?compare=<thread>`. Phones switch between main and side panes. Closing a drafted tab asks before discarding it; drafts do not survive reloads.
- **Composer:** machine, account login, directory, model and approval mode appear together, including during approvals. A searchable recorded-file picker reuses paths from this thread's authorized Changes snapshot; it is not a filesystem browser and does not attach contents. References use an encoded `file:` code span, separate from `@teammate` addressing. Reads still execute through normal account and approval boundaries. Failed sends retain the draft.
- **Usage:** current context is explicitly unavailable because the backend does not report it. Cumulative accounted tokens, the configured token budget and remaining budget are separate; no context percentage, monetary balance or provider-billing precision is invented.

Local evidence from current source:
- 147 console tests passed, including separate-call search keys, live-to-stored search replacement, per-file diff boundaries, and preserving a starter's draft while swapping a read-only comparison. Application and end-to-end TypeScript checks passed.
- Production Vite build passed with a temporary output directory because the shell could not create the usual `web/console/dist`. Existing large-chunk warnings remain.
- Chromium with fixture API/event responses exercised search navigation, partial-history errors, live persistence without double counting, a per-file worker failure/retry, actual worker parsing, two-pane viewing, draft restoration, nonstarter read-only controls, unusual file-reference encoding and a send to the correct thread. The worker peak was one in a single review panel.
- Desktop/light (1440×1000) and phone/dark (375×812) surfaces were inspected. Phone tab overflow was fixed; the page has no sideways scroll. Workspace WCAG A/AA automated checks reported no violations in those exercised states. This is local browser evidence, not Linux/PostgreSQL/Firecracker integration proof.

## Usage, context management and streamed tasks (2026-10-18)

Requested from the three reference screenshots; implementation explicitly authorized by "implement console-c2-chat.md". **Implemented and functionally verified 2026-10-18.** The user's later instruction prioritized live-data verification first. Scoped usage, request context, compaction lifecycle and durable reported tasks passed real Dex/PostgreSQL/HTTP/SSE/browser acceptance on desktop and phone: 36 settled model calls, 14 request-context events, 2 task updates, and installed/fallback compaction outcomes. Selected Rust control tests passed 99/99 and host suites 64/64; focused UI checks, final TypeScript and the console build passed. The full console suite passed 150 before the final browser fixes; affected tests passed afterward. See the [live-data report](../experiments/live-data-verification-2026-10-18/README.md) for source/binary hashes, red proofs and the resource-bounded Rust profile. The separate [account-cutover gate](../experiments/account-cutover-verification-2026-10-18/README.md) subsequently passed, including final desktop/phone console acceptance (4 passed, 26 scenario-gated skips). **No commit, push or release is authorized.** fcnest remains running; Nix stays blocked on dedicated remote-builder access, without a fcnest fallback. These are three distinct data surfaces, not different labels for `threads.tokens_used`.

### `/usage`: accounting and budgets

- Add a Usage surface and a local `/usage` composer command that opens it without sending a model message or executing a guest command. Show the selected person/team scope, period, request count, input/output/cache tokens, accounted cost, configured budgets and remaining budget. Details drill into authorized calls; refresh preserves scope and reports its timestamp, stale data, missing measurements and failures explicitly.
- Aggregate the underlying call ledger once per call, not `threads.tokens_used` across parents and children: `threads/journal.rs::add_usage` already charges each child to every ancestor. Separate turn and memory-compression calls. Missing provider usage or pricing is unknown, not a free request or exact zero spend; pending/uncertain calls remain visibly unsettled.
- Personal data stays personal; team totals/details require the existing authorization for that scope. Never fetch a wider dataset and filter it in the browser. Any real quota/reset display needs a supported, authorized provider source with its own freshness; do not infer subscription quotas from Hearth's budget or introduce subscription credentials to imitate the screenshot. Activity/history follows these same scoped records and exposes missing coverage.

### Context-window management: the active request, not lifetime usage

- Open context details from the thread's context indicator. Show model, request identity, measurement time/source, occupied tokens, actual model capacity, output reserve and headroom to the runtime's real compaction threshold. Break down system instructions, tool schemas, memory/skills and messages/tool results only where the backend can measure or estimate them. Label estimates; leave unknown categories unknown. Do not copy the reference's 500K capacity or 85% threshold, count cache hits as extra occupancy, or substitute cumulative billed tokens for current context.
- The implemented integration instruments the exact request assembled in `threads/run.rs` and actual `Threads::summarize` persistence. Before a provider reply, counts are explicitly serialized-request-byte estimates; correlated provider input counts replace the total when available, without adding cache hits twice. `context_window_tokens` is optional operator configuration; unknown capacity stays unknown. Hearth's memory tree has no token-window auto-compaction threshold, so none is invented. The separate `hearth-agent-context` library is not a claimed runtime policy. Installed memory-part events commit with node/view writes and report byte counts, not a fictional full-window token reduction. These paths have native integration and browser evidence in the verification report; they do not establish a token-window auto-compaction policy.
- Show compaction started/succeeded/failed/refused and before/after measurements where available. Manual compaction, if offered, requires the starter's existing steering authority and a safe execution boundary; it cannot race an in-flight tool cycle. Preserve constraints, approvals, unresolved tool outcomes and the original durable history. Publish an installed result only after durable commit; failure/restart must retain the last committed state, not claim space was reclaimed.

### Streamed tasks: durable progress, not a completion certificate

- Add a compact collapsible task view in the conversation, updated as structured events arrive, with phase and overall counts, stable task identifiers, pending/in-progress/done/blocked states and explicit blocker text. Keep it usable while text and tool output stream; status must remain understandable without color or animation.
- Reuse the authorized thread journal and existing event stream. A bounded task-update capability appends under the thread/run authority and current lease; it cannot execute commands or change grants. Persist before publishing. Stable operation identities make retries idempotent; sequence-based replay and an explicit frontend reducer reconstruct the same list after reconnect/reload without duplicate updates or rewriting old journal rows. No parsing checkboxes from assistant prose, separate polling loop or second task journal.
- A model-reported task completion is labeled as reported progress. Only deterministic checks with durable evidence can mark it verified or satisfy an execution/release gate; a green checklist cannot complete a turn, certify an artifact or bypass verification. A crash or lost connection does not mark unfinished tasks done; the UI reports stale progress and preserves blockers through replay and context summarization.

Acceptance before calling these built: exercise the real producer → committed ledger/journal → authorized API/event stream → UI consumer for every added field/event. Prove cross-person isolation, parent/child accounting without double counting, unknown/stale/error states, context changes and failed compaction, and duplicate/reconnect/restart task replay. Model self-assessment is not verification evidence. Reuse the existing console tokens and two-pane authority boundaries; no new chart or window-manager dependency is required.

## Machines presentation (2026-10-18)

Implemented the requested warm system-monitor presentation without inventing telemetry: machine articles, state and image/account context, configured CPU/memory/disk cards, and native section navigation on machine details. Existing lifecycle, Connect, Accounts, sharing, clone and audit authority checks remain. Capacity is labeled as allocation/provisioning, not live usage; CPU load, memory pressure, GPU/process lists and activity history remain unavailable rather than fabricated.

Local application/E2E TypeScript and production build passed; 27 focused machine/format/role tests passed. Browser fixture verification covered list/detail at desktop/phone widths in light/dark themes (eight cases), with no horizontal overflow and zero automated WCAG A/AA violations after correcting two light-theme contrast failures. Start/stop state, personal VS Code directory, keyboard section navigation and read-only viewer controls were exercised. These fixture checks are not guest proof. The later current-source Linux console smoke exercised the embedded presentation and account/authority flows on desktop and phone: 4 passed, 26 scenario-gated skips; see the [account-cutover report](../experiments/account-cutover-verification-2026-10-18/README.md). No fabricated resource charts or new UI dependency were added. No commit, push or release is authorized.

## Not in this plan

- T3's rich editor (TipTap), attachments, slash commands other than the queued local `/usage`, the model fan-out and the terminal drawer.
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
