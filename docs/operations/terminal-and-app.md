# Browser terminal and installable app

## Terminal

A machine's page has a **Terminal** button for everyone who may log in to
it (the same right as `hearth ssh`). It opens a login shell, as you, in the
browser.

- **How it connects.** The control plane opens the session the way `hearth
  ssh` does:
  - plain OpenSSH to the machine's sshd, with the host key pinned;
  - a key pair made for this session only;
  - a five-minute certificate for your principal on that machine. It is
    recorded with the session in its key id (`terminal=<id>`), next to your
    other certificates.

  A stopped machine is started first, and an open terminal keeps it from
  stopping for idleness, as a tunnel does.
- **Size and keys.** The window size reaches the shell (`stty size`,
  full-screen programs). On phones and tablets a key bar adds Esc, Tab,
  Ctrl-C, Ctrl-D and the arrows.
- **When it ends.**
  - Losing access (removed from the team, grant revoked, session signed
    out) closes an open terminal within a second, even if nothing is typed.
  - Exiting the shell closes it.
  - A broken connection shows Reconnect.
- **Limits and security.**
  - At most 64 terminals per control-plane process.
  - The WebSocket accepts only same-origin browser sessions (the Origin
    check every upgrade has) or bearer tokens.
  - The session's key and certificate live in a private temporary
    directory, removed when the session ends.
- **Styling under the CSP.** The console is served with `style-src
  'self'`. xterm.js styles itself with `<style>` elements, which that policy
  blocks. The console copies them into constructable stylesheets (allowed
  through the CSSOM) instead of weakening the policy. Checked in Chromium
  under the exact policy: blocked without the copy, applied with it.
- **Loading.** The terminal emulator (`@xterm/xterm` 6.0.0, MIT) is loaded
  only when the terminal page opens: 337 KB (85 KB compressed) in its own
  chunk.

API: `GET /api/v1/teams/{team}/machines/{machine}/terminal?cols=&rows=`,
upgraded to a WebSocket.
- Binary frames carry the terminal's bytes both ways.
- A text frame `{"type":"resize","cols":N,"rows":N}` resizes it.

## Installable app

The console is a web app that phones and desktops can install: Add to Home
Screen on iOS and Android, Install in desktop Chromium. It then opens in its
own window with its icon.

- `manifest.webmanifest`: name, icons (192, 512, maskable, SVG),
  standalone display.
- `sw.js`: keeps only the console's own files, so the app opens without a
  network.
  - **Kept:** the page shell (the network's copy first, the kept copy when
    offline) and the fingerprinted `/assets/*`.
  - **Never kept:** API responses, sign-in pages, probes, other origins or
    redirects. Nobody's data is stored on the device by it.
- The worker is registered in production builds only.

## Not built

- **A native iOS or Android app.** This machine has no Xcode (only the
  Command Line Tools) and no Android SDK, so a native app cannot be built
  or run here. The installable web app covers phone use: the same pages,
  approvals and terminal. Push notifications are not built.
- **Terminal recording or sharing.**
