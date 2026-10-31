# Inbox, Papercuts, Skills and Notes as compact rows, 2026-10-31

Owner's request: these pages "need a fix UX wise … vercel ui ux logic while
keeping what we have". Nothing was removed; the pages are rearranged.

## What changed

- **Shared rows** (`.rows` in `styles.css`). What an item is sits on the
  left: a title line plus at most two lines of text. When and what to do sit
  on the right. A boxed list stands alone; inside a card, the card is the
  box. Rows stack on phones. Actions are small, with one primary at most.
- **Readable provider errors** (`readableError` in `format.ts`). Text that
  embeds a provider's error object shows that object's message and code.
  Other text is unchanged.
- **Inbox.** One boxed list. The kind is a chip coloured by what it asks of
  you: decisions and pauses in attention, failures in danger, done in ok,
  proposals in accent. The title is the link, and the whole row is
  clickable. The body is clamped to two lines, and a failure shows the
  provider's message instead of raw JSON. Team and time sit on the right,
  with an unread dot at the end.
- **Papercuts.** One header row holds the summary, the category and kind
  chips, and a small Resolve button. Then come the seen/reopened/last-thread
  line and the evidence: a provider error's message and code, with the raw
  output under "Raw output". Other output is a short block of at most a few
  lines.
- **Skills.** One row per skill: name, newest version, state, description.
  Earlier versions sit under it with their own actions. Actions are a quiet
  Procedure toggle, a quiet Retire, and a small Publish for drafts. The
  index usage moved next to the heading, so the "Index capacity" disclosure
  is gone.
- **Notes.** The character usage sits next to "Team notes". Each note is a
  row with its badges, date and a quiet Remove. Agent proposals are one
  section, "Proposed by agents", with a waiting count. That replaces a
  collapsible "Agent suggestions · N waiting" wrapper that repeated the
  heading. Accept is small and primary; Edit and Decline are quieter.
- **Disclosures** such as "How skills become available" use a smaller,
  muted summary.

## Evidence

On hearthtest, with this branch:

- Console typecheck clean. vitest passed 60 files and 505 tests before the
  `readableError` tests were added, then `tests/format.test.ts` passed 18 of
  18.
- `vite build` succeeded.
- The new `readableError` test fails (1 of 18) with the parser disabled, and
  passes once it is restored.
- Screenshots. [`shots.mjs`](shots.mjs) drove a built console under
  `vite preview`, with mocked API data shaped like the owner's screenshots
  and the staged headless Chromium. Each page showed no sideways overflow
  and no page errors, at 1440 px dark and 390 px light:
  - inbox: [desktop](inbox-desktop-dark.png), [phone](inbox-phone-light.png)
  - papercuts: [desktop](papercuts-desktop-dark.png), [phone](papercuts-phone-light.png)
  - skills: [desktop](skills-desktop-dark.png), [phone](skills-phone-light.png)
  - notes: [desktop](notes-desktop-dark.png), [phone](notes-phone-light.png)

## Not covered

- No run against a live control plane; the data is mocked.
- No red proof file under `tests/mutations` for this layout work. The
  changes are presentational, and their behaviour (links, accessible names,
  decisions) is held by the existing page tests, which still pass unchanged.
