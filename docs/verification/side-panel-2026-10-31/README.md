# The thread's side panel and a wider conversation, 2026-10-31

Phase 3a of [the in-machine desktop](../../plans/in-machine-desktop.md#the-side-panel).
The owner asked for "the hearth chat to be larger … with the collapsable side
where we can manage files, and everything from there".

## What changed

- **One side panel, four tabs.** The Changes panel became a tabbed panel:
  Files (the changes card, as before), Agents (the thread's subagents with
  their state, tokens and Compare, moved out of the conversation), Tasks (the
  agent's phases) and Artifacts (pages and drawings the agent showed). Each
  tab has an empty state. The Desktop tab comes with the live view (3b).
- **A rail when closed.** On screens 1024 px and wider, the closed panel is a
  44 px rail of tab icons, with the changed-file count on Files. Below 1024 px
  there is no rail; the header's **Side panel** button opens the panel as a
  sheet over the thread, as the Changes panel did.
- **Resizable, remembered.** A handle on the panel's left edge (pointer, or
  arrow keys) sets its width between 320 and 960 px, kept in this browser's
  storage when it is available.
- **Wider conversation.** The Hearth profile's reply width went from 736 to
  880 px, and the thread workspace's own 46rem caps now follow the reply width
  (`--reply-width`), so profiles set the width everywhere.
- **Addresses keep working.** `?changes=1` still opens the panel on Files;
  other tabs are `?changes=agents`, `tasks`, `artifacts`.
- Renamed controls: the header toggle is **Side panel**, the close button
  **Close the side panel**; tabs follow the ARIA tabs pattern (arrow keys move
  between them).

## Evidence

On hearthtest, from this branch's `web/console`:

- `tsc --noEmit` (app and e2e) clean.
- vitest: 62 files, 516 tests passed, 5 of them new in
  `tests/workspace-panel.test.tsx` (the rail opens a tab; arrow keys and
  close; no rail where the panel covers the thread; an unknown tab falls back
  to the first; the width is remembered). Seven existing assertions in
  `tests/pages.test.tsx` follow the renamed controls, and two open the Agents
  tab before Compare.
- oxlint 1.90.0 on the changed files: no new warnings (one existing warning
  in `tests/pages.test.tsx` at an unchanged line).
- `vite build` succeeded.
- Screenshots: [`shots.mjs`](shots.mjs) drove the built console under
  `vite preview` with mocked data and the staged headless Chromium. It found
  no page errors and no sideways overflow; the conversation wider than 736 px
  with the panel closed; every tab selectable; the subagent listed; no rail
  on a phone:
  - closed: [1440 dark](closed-desktop-dark.png), [1280 light](closed-desktop-light.png)
  - Files: [1440 dark](files-desktop-dark.png), [1280 light](files-desktop-light.png), [phone](files-phone-light.png)
  - Agents: [1440 dark](agents-desktop-dark.png), [1280 light](agents-desktop-light.png), [phone](agents-phone-light.png)
  - Tasks: [1440 dark](tasks-desktop-dark.png), [1280 light](tasks-desktop-light.png)
  - Artifacts: [1440 dark](artifacts-desktop-dark.png), [1280 light](artifacts-desktop-light.png)

## Not covered

- No run against a live control plane; the data is mocked.
- The Files tab shows what the thread changed. Browsing the working folder
  read-only (owner's choice 1) needs a files API and is not built yet.
