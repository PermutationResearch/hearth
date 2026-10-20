# Browser terminal and installable app (2026-10-20)

Conformance review: "a browser terminal and a native mobile app" were not
built. Guide: [terminal and app](../../operations/terminal-and-app.md).

## What was built

**Server** (`src/terminal.rs`, route `.../machines/{machine}/terminal`):

- **Login.** A per-session key and a five-minute certificate for the
  person's principal, recorded with `terminal=<session>` in its key id.
  Then plain OpenSSH, with the host key pinned.
- **Window size.** A pseudo-terminal through `rustix` (`pty`, `termios`;
  no `unsafe`, which the workspace denies), with `setsid --ctty`, so window
  sizes reach the shell.
- **I/O.** Blocking reads and writes on two threads per session, joined by
  bounded channels. (The non-deprecated tokio `AsyncFd::register` is
  `unsafe`.)
- **Authority.** Re-checked on every frame and every second, as for
  tunnels. The session wakes the machine and keeps it awake like a tunnel.
- **Cap.** 64 sessions per process.

**Console:**

- **Terminal page** (`TerminalPage.tsx`, lazy). It uses `@xterm/xterm`
  6.0.0 and `@xterm/addon-fit` 0.11.0, both MIT and pinned; `npm audit`
  reports 0 vulnerabilities.
- **Protocol bridge** (`terminal.ts`): output, UTF-8 and binary input,
  deduplicated resizes, and end reasons.
- **Phone key bar.**
- **CSP-safe style mirror.**
- **Installable app:** manifest, icons, and a narrow service worker
  (`public/sw.js`). The server types the manifest
  `application/manifest+json`.

## Results (aarch64 `fcnest`; Chromium in the desktop app's browser pane)

- **Rust tests.**
  - `tests/terminal.rs`, 2/2 with a real sshd. It logs in as the person;
    `stty size` reports `30 100`, then `41 132` after a resize; the
    certificate is recorded with `terminal=`; `exit` closes the socket. A
    viewer is refused (403/404), and a member removed from the team is cut
    off within the authority check.
  - `console` unit test: the manifest type, and `no-cache` for `sw.js`.
- **Mutants, each red on its target.**

  | Mutant | Target |
  | --- | --- |
  | resize ignored | window-size test |
  | no `--ctty` | window-size test |
  | no authority loop | cut-off test |
  | certificate not marked | window-size test |
  | manifest type removed | console unit test |
  | service worker answering API requests | worker test |
  | service worker keeping redirects | worker test |
- **Console.** Whole suite 199/199 (`terminal.test.ts` 6,
  `service-worker.test.ts` 3); typecheck clean. Production build: the
  terminal is its own 337 KB chunk (85 KB gzip), and `dist/` holds the
  manifest, `sw.js` and icons.
- **CSP in a real browser.** The console's exact policy was served from a
  scratch page.
  - xterm alone: 8 `style-src` violations, and the terminal text keeps the
    default color `rgb(0, 0, 0)`.
  - With the mirror: the theme color `rgb(0, 255, 0)` applies (3 adopted
    sheets); screenshot taken.

## Not covered

- No end-to-end browser test of the full console with a signed-in session
  and a real machine. The pieces are tested separately: the server with a
  real sshd, the page logic in jsdom, the CSP in Chromium.
- No install on a real phone. No native app (no Xcode or Android SDK on
  this machine).
- Push notifications.
