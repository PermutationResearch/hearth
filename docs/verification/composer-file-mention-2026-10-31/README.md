# Mentioning a changed file from the composer, 2026-10-31

The owner wasn't sure about the composer's "Reference a recorded file"
disclosure. It was always shown under the message box, even when there was
nothing to pick, with a paragraph of jargon ("latest authorized changes
snapshot, not a filesystem browser") and an empty-state instruction ("Open
Changes and refresh to capture a listing if you have permission").

## What changed

- **A footer button replaces the disclosure.** It sits next to the mode
  control: a file icon and the number of changed files. Its accessible name is
  "Mention a changed file". It appears only when the thread's latest changes
  snapshot lists files. With none, the composer shows nothing for files.
- **A search tray, inside the composer.** The button opens a tray on its own
  row above the footer controls, with the search focused. Each result shows the
  file name in mono and its folder muted; the accessible name is the full path.
  Enter takes the first match. Escape closes the tray and returns focus to the
  message, and a click outside closes it too. Choosing a path closes the tray.
- **One plain line of explanation:** "Adds the path to your message. The agent
  reads the file itself." It replaces the paragraph. Over 30 matches, the line
  starts with "Showing 30 of N; type to narrow."
- **Same token.** Choosing a file inserts the same `` `file:"path"` `` token at
  the cursor as before (`reference` in `Composer.tsx` is unchanged).

The tray is inline rather than a floating popover. In the thread workspace the
composer dock scrolls (`overflow-y: auto`), so a popover above the composer
was cut off, search field included, and on phones it ran past the right edge.
The first screenshot run showed both problems. The script now fails if the
search box is covered or the tray touches the composer's edge.

## Evidence

On hearthtest, from a `git archive` of slice-2 cec0732 with this change copied in:

- Console typecheck clean; oxlint 0 warnings on the changed files.
- vitest passed 61 files and 511 tests, 4 of them new in
  `tests/composer-files.test.tsx`. Before this change no test covered the file
  picker.
- Red proof `tests/mutations/console-file-mention-hidden-without-files`:
  baseline PASS; with the defect (the button shown with no files) the check
  failed and matched `expect`; restored PASS.
- `vite build` succeeded.
- Screenshots. [`shots.mjs`](shots.mjs) drove a built console under
  `vite preview`, with a mocked thread whose snapshot lists seven changed files
  and the staged headless Chromium. It reported no page errors, no sideways
  overflow, the search box uncovered, the tray inside the composer, the token
  inserted, and nothing shown without files, at 1440 px dark and 390 px light:
  - closed: [desktop](composer-desktop-dark.png), [phone](composer-phone-light.png)
  - searching "console": [desktop](composer-search-desktop-dark.png), [phone](composer-search-phone-light.png)
  - after choosing: [desktop](composer-picked-desktop-dark.png), [phone](composer-picked-phone-light.png)
  - no changed files: [desktop](composer-no-files-desktop-dark.png), [phone](composer-no-files-phone-light.png)

## Not covered

- No run against a live control plane; the data is mocked.
