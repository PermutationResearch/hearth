# Second pass on Skills, Notes, Inbox and Papercuts, 2026-10-31

The owner said the first pass still needed "a lot of refinement on the UX UI"
of Skills and the other sections. This pass applies Vercel-style list patterns
and keeps every feature.

## What changed

- **Create from the header.** Skills gets a **New skill** button in the page
  header; Notes (team and personal) gets **New note**. Each opens the create
  panel at the top of the page, with a close button. The panel holds the
  same AI draft and manual form as before. It stays mounted while closed, so
  a draft in progress survives closing it. The empty-state buttons are named
  "Write the first skill" and "Add the first note".
- **One visible action per row, the rest in a ⋯ menu** (`RowMenu`: opens
  under its button, takes focus, closes on a choice, Escape or an outside
  click, and returns focus).
  - Skills: Publish stays visible on drafts a manager may publish. Show
    procedure and Retire are in the menu; Retire keeps its full accessible
    name, "Retire <skill> version <n>".
  - Notes: Remove is a trash icon with its accessible name unchanged.
- **Less text before the content.** Skills has its subtitle and a small "How
  skills become available" disclosure. Notes has one line pointing to Skills
  and Rules. The skills list header shows "4 skills · 1 published" and the
  index usage.
- **Tabs, not checkboxes, for filters** (`Filter`: segmented, `role="tab"`).
  The Inbox has Unread | All, and Papercuts has Open | All. The browser
  notifications opt-in moved to a quiet line under the Inbox list.
- **Agent suggestions as a callout** above the notes, with an "N waiting"
  chip. With none waiting it shrinks to one quiet line ("None waiting.").
- **Empty states**: an icon, one sentence and, where it applies, one action
  (Inbox: "You're all caught up").
- **Host cards** no longer print the literal build label "unknown" after
  "Not confirmed".
- Header buttons keep their label on one line on phones.

## Evidence

On hearthtest with this branch:

- Console typecheck clean.
- vitest passed 60 files and 507 tests. Tests that create something now open
  the panel first, and the skills tests open the row menu to find Retire.
- `vite build` succeeded.
- Screenshots. [`shots.mjs`](shots.mjs) drove a built console under
  `vite preview` with mocked API data, using the staged headless Chromium.
  There were no page errors and no sideways overflow at 1440 px dark and
  390 px light.
  - [inbox, desktop](inbox-desktop-dark.png) and [phone](inbox-phone-light.png)
  - [papercuts, desktop](papercuts-desktop-dark.png)
  - [skills](skills-desktop-dark.png), [a row's menu](skills-menu-desktop-dark.png),
    [the New skill panel](skills-new-desktop-dark.png) and [phone](skills-phone-light.png)
  - [notes, desktop](notes-desktop-dark.png) and [phone](notes-phone-light.png)

An earlier screenshot run was served by a stale `vite preview` left over
from a previous run, which still held the replaced tree. It was killed, and
the screenshots here come from a fresh build of this tree.

## Not covered

- No run against a live control plane; the data is mocked.
- No red proof for the layout itself. The behaviour the pages carry (who may
  publish, retire, remove or decide; links; what is saved) is held by the
  existing page tests, updated only to open the panel or menu first.
