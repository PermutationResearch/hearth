# A desktop inside the machine: agents that use Linux apps

Status: approved, 2026-10-31, from `slice-2/control-plane` `57d1212`. The
owner fixed two decisions (below) and accepted all four recommended
[choices](#choices-the-owner-made) without changes. Phase 0 (both spikes),
phase 1 (the driver), phase 2 (the agent's tools) and phase 3 (the side
panel and the live view) are built ([phase 1](#as-built-phase-1-2026-10-31),
[phase 2](#as-built-phase-2-and-spike-2-2026-10-31),
[phase 3](#as-built-phase-3-2026-10-31)). Take over is not.

## Why

A thread's agent works through a shell and files. Much real work happens in
apps with a window: a browser behind a login, a GUI installer, a desktop
tool with no command line. Today the agent can't use them, and the person
can't watch it try.

Tools such as vercel-labs/agent-desktop (Apache-2.0, a Rust CLI) show that
an agent can drive desktop apps through the OS accessibility tree rather
than screenshots: it reads a list of buttons, fields and menus with stable
references, then acts on one. They run on the person's own computer, as the
person, with no sandbox.

**Owner decisions, 2026-10-31:**
- **Inside the machine.** Desktop apps run in the machine's own optional
  Linux desktop, inside the Firecracker guest, as the person's UID. No
  bridge on the person's Mac and no agent process on the host.
- **Hearth's own driver.** Hearth writes its own driver. agent-desktop is a
  reference for behavior only: this plan describes what it does in our own
  words ([behavior we take](#behavior-we-take-from-agent-desktop)), and no
  code is copied from it.

## What the person sees

- **A wider thread.** The conversation takes the space the page has. A
  collapsible panel on the right holds what belongs to the thread: Desktop,
  Files, Agents, Tasks, Artifacts ([the side panel](#the-side-panel)).
- **Desktop tab.** A live, view-only picture of the machine's desktop while
  the agent works. **Take over** gives the person the mouse and keyboard;
  the agent waits until they hand it back.
- **In the conversation.** Each desktop action is a tool call like any
  other: what was clicked or typed, whether it was delivered, and an
  approval card in ask mode.

## The pieces

### 1. A desktop in the guest (optional, per machine)

- **X11, not Wayland.** Wayland screenshots go through a portal that asks a
  person to consent, and its input path is compositor-specific. X11 with a
  non-compositing window manager gives whole-screen capture and one input
  path (XTEST).
- **One process for display and view.** TigerVNC's `Xvnc` is an X server
  that also serves VNC, so the agent's display and the person's view are the
  same screen. The window manager is openbox. A session D-Bus and
  `at-spi2-core` provide the accessibility bus. Rendering is software: the
  guest kernel (Firecracker CI 6.1) has no DRM, which `Xvnc` does not need.
- **Started as the person, found by the tool.** Agent calls run with a
  scrubbed environment (`env -i`, `sshca.rs`), so nothing inherits
  `DISPLAY`. The desktop's launcher writes its addresses (`DISPLAY`,
  `DBUS_SESSION_BUS_ADDRESS`) to a 0700 file under the person's runtime
  directory, and the driver reads it. Started on first use, stopped with the
  machine.
- **Sized for it.** A desktop needs more than the 1 GiB default: the machine
  is created or resized with 2 vCPUs and 2–4 GiB. The spike measures it.

### 2. `hearth-desktop`, the driver

A new crate and binary, installed in desktop images. Pure Rust, with no
system libraries linked: `zbus` (MIT) for D-Bus and AT-SPI, `x11rb`
(MIT/Apache-2.0) for XTEST, XKB and screen capture, `png` for images.

- **One JSON object per call** on stdout, with a version, `ok`, and `data` or
  `error`. Exit 0 on success, 1 on a reported error, 2 on bad arguments.
- **Commands:** `status`, `apps`, `windows`, `launch`, `snapshot`, `find`,
  `get`, `act`, `wait`, `screenshot`.
- **Snapshots with references.** `snapshot` lists one window's elements
  (role, name, value, states, actions, bounds) and gives each actionable one
  a reference scoped to that snapshot (`s<snapshot>:e<n>`). A reference
  from an older snapshot is refused as stale, never resolved by guessing.
  A snapshot that runs out of time says `complete: false`.
- **Acting semantically first.** `act` uses the element's own accessibility
  action, text or value interface: no pointer moves and focus doesn't
  change. Physical input (XTEST pointer and keys) only when the call asks for
  it, and then only after checking that the element is visible, enabled and
  under the point.
- **Every result says what happened.** Delivery is one of `not_delivered`,
  `uncertain`, `delivered` or `verified`. Only `not_delivered` is safe to
  retry. This is Hearth's own uncertain-call rule, so the journal and the
  driver agree.
- **Refusals by policy:** key combinations that leave the app (Alt+F4,
  Alt+Tab, Ctrl+Alt+F1–F12, Super and the like), held keys, and reading a
  password field's text.

### 3. Tools the agent gets

| Tool | Class | Changes | Replay | What it does |
| --- | --- | --- | --- | --- |
| `desktop_look` | Inside | no | Safe | status, apps, windows, a snapshot or `find` |
| `desktop_act` | Inside | yes | Never | click, type, set a value, press keys, select, scroll into view, launch an app |
| `desktop_wait` | Inside | no | Safe | until a window, text or element appears, bounded |

- **Offered only where they work:** the thread's machine has a desktop and
  the thread was started by the person the desktop runs as. Like
  `integration_run` without a factory, they are not offered otherwise.
- **Inside, like `bash`.** A desktop app can reach the network, and so can
  `bash`. Ask mode holds every `desktop_act`; auto runs it.
- **Text first.** The agent reads the accessibility tree, not pixels.
  Screenshots for the model are phase 5: no tool returns an image to a model
  today (`tools::Outcome` is text only).

### 4. The live view

- **VNC over the existing tunnel pattern.** `/tunnel` already relays one
  authenticated byte stream to a guest, rechecking authority on every frame
  and once a second, under the terminal's session cap. It is hard-wired to
  port 22. The view needs a stream to the guest's VNC port, reached as the
  person with `ssh -W` (the same path `expose_port` plans:
  `machine-aware-tools.md`, slice 3, whose forwarding spike is unrun).
- **A VNC client in the console**, loaded only when the Desktop tab opens
  (noVNC, MPL-2.0), view-only unless the person has taken over.

### 5. Take over

A person action journaled like a person command (`person-commands.md`):
- `desktop.takeover.started` and `desktop.takeover.ended` events, each with
  an audit row; starter only; the thread must be idle, and it holds the
  thread's lease so the agent can't act meanwhile.
- While taken over, input from the console reaches the desktop; when handed
  back, the agent is told what changed (a fresh snapshot on its next look).

### The side panel

The thread page's right-hand `changes-panel` becomes a tabbed, collapsible
workspace panel; the conversation widens to fill what is left.

- **Tabs:** Desktop (when the machine has one), Files, Agents (subagents and
  fleet workers, grouped Working / Idle with live state), Tasks, Artifacts.
- **Collapsed** to a narrow rail of icons; **resizable**; the open tab and
  width are remembered per viewer. Below 1024px it covers the thread, as the
  Changes panel does today.
- **Chat width.** The conversation's 46rem cap becomes the profile's reply
  width, with a wider default; when the panel is collapsed it may use the
  full column.
- **Profiles.** The UI profile's slot list is closed
  (`docs/contracts/ui-profile-v1.md`). Desktop, Files and Agents are new
  slots: a contract change in the TypeScript validator, the Rust validation
  and the doc.

## Behavior we take from agent-desktop

Read from its public documentation (README, CONCEPTS, docs/, skills/), in
our own words; Hearth's driver is written from this list, not from its code.
- The accessibility tree is the primary interface; pixels are optional.
- References belong to one snapshot; stale or ambiguous ones are refused,
  with a reason the agent can act on (take a new snapshot; name the window).
- Semantic actions by default; physical input is opt-in and checked first.
- Each result carries delivery and retry safety; only "not delivered" is
  safe to retry.
- On Linux: the accessibility bus is found through the session bus; apps
  that started before the bus never appear; Chromium needs
  `--force-renderer-accessibility` (and `ACCESSIBILITY_ENABLED=1` without a
  settings daemon); Qt needs `QT_ACCESSIBILITY=1`; terminal text isn't
  readable; some GTK4 hidden-text fields are not marked as passwords.
- Snapshots, screenshots and clipboard contents are private data.

## Choices the owner made

All four recommended options, accepted 2026-10-31.

1. **Files tab scope.** *Chosen:* read-only browse of the thread's
   working folder plus the changed files and diffs (a new read-only files
   API). Not chosen: changed files only (exists today), or a full manager
   with upload, rename and delete under approval.
2. **Whose desktop.** *Chosen:* one desktop per machine, run as the
   machine's owner; only the owner's threads drive it, others may watch.
   Not chosen: one desktop per person on a shared machine.
3. **Which image first.** *Chosen:* a desktop module for the NixOS
   image (its recipe is in the repo); the Ubuntu image is operator-supplied,
   so a package list for it follows the spike.
4. **Class of `desktop_act`.** *Chosen:* Inside, like `bash`.
   Not chosen: Outside, so auto mode asks too.

## Phases

0. **Spikes, each answering one question:** does `Xvnc` + openbox +
   at-spi list a GTK and a Chromium window inside a Hearth guest, and in how
   much memory; does `ssh -W` forwarding work under the login dispatcher.
1. **The driver** (`crates/hearth-desktop`) against `Xvnc` on hearthtest,
   with a fixture GTK app.
2. **The tools**, gating and journaling; eval cases at desktop decision
   points.
3. **The side panel** and the wider thread; Desktop tab view-only.
4. **Take over.**
5. **Screenshots for the model:** image results through `Outcome`, the
   journal, the request builder and the provider adapters.

## Tests and red proofs

- A stale reference is refused, never resolved to another element.
- Only `not_delivered` is marked safe to retry; a lost reply is uncertain.
- A blocked key combination is refused before any input.
- `desktop_act` waits for a person in ask mode, and is never replayed.
- The tools are not offered without a desktop, or to another person's thread.
- The view relays nothing after the person loses access to the machine.
- While taken over, `desktop_act` is refused; after hand-back it works.
- A password field's text is never read.

## Not in scope

The person's own computer, a Mac bridge, Wayland, GPU rendering, audio, and
recording the desktop as video.

## As built: phase 1 (2026-10-31)

**Spike 1, on hearthtest itself** (Ubuntu 26.04, not yet inside a
Firecracker guest). With TigerVNC `Xvnc`, openbox, a private session D-Bus
and `at-spi2-core`, the accessibility registry listed GTK's widget factory:
261 elements, 114 of them actionable, with roles and names. The desktop
itself used about 90 MB resident (Xvnc 25, openbox 21, the accessibility
bus and registry 30, D-Bus); the GTK app another 135 MB. Not yet answered:
the same inside a guest on the Firecracker CI kernel, and Chromium.

**`crates/hearth-desktop`**, a library and the `hearth-desktop` binary:
- `start` / `stop` / `status`: `Xvnc` on the first free display, serving VNC
  only on a 0600 Unix socket in the 0700 state directory (no TCP), plus the
  session bus and openbox. The session bus starts the accessibility bus
  launcher itself (with `DISPLAY` in its activation environment), and the
  session records whichever process owns `org.a11y.Bus`: starting a launcher
  of its own raced the bus's activation, and the recorded one could lose and
  exit (the one unexplained failure below). The addresses are saved in
  `session.json`; a call whose session has died names the process that
  stopped and the end of its log.
- `windows`, `snapshot`, `find`, `get`: a compact tree of one window, its
  actionable elements numbered `s<snapshot>:e<n>`; password fields withheld.
- `act click|select|toggle|type|set-value|focus|scroll-to REF`: through the
  element's own Action, EditableText, Value or Component interface;
  `--physical` clicks with XTEST only after a hit test at the element's
  centre. `type` and `set-value` read the text back and say `verified`.
- `press KEYS` (XTEST; desktop combinations refused), `wait`, `launch`,
  `screenshot` (the root window as a PNG).
- Dependencies: `zbus` 5 (MIT), `x11rb` 0.13 (MIT/Apache-2.0), `png`.

**Checks**, on hearthtest: `cargo test -p hearth-desktop` (8 rule tests) and
the 5 live tests (`--ignored`: a semantic click checks a radio button; an
older snapshot's reference is refused as stale and safe to retry; set-value
on an entry reads back; Alt+F4 is refused and the app stays; a screenshot is
a 1024×768 PNG) passed three runs in a row. One earlier run failed once,
before testing anything: right after `start`, `launch` found a session
process dead. It did not happen again in five runs; the error now names the
process and its log, so a repeat says which. clippy `-D warnings` clean.

**Red proofs**, each caught on hearthtest:
`desktop-stale-ref-never-resolved`, `desktop-retry-only-when-not-delivered`,
`desktop-blocked-keys-refused`.

## As built: phase 2 and spike 2 (2026-10-31)

**Spike 2, on hearthtest** (a throwaway pool, the Ubuntu 24.04 image, a
machine started with account `alice`, SSH as alice with a short-lived user
certificate through the login dispatcher, never root):
- `ssh -W 127.0.0.1:8765` to a server on the guest's loopback: HTTP 200;
- `ssh -L`, one session: three connections answered;
- a forward to a 0600 Unix socket owned by alice: connected;
- a detached background process does not hold the SSH call open (0.3 s).
The guest's sshd leaves TCP forwarding at its default, and Hearth sets no
`ForceCommand`. One run stalled for about 40 minutes at the step that starts
a background listener; it did not happen again, so calls that start
something get a client-side time limit. The live view can forward the VNC
Unix socket directly, without a TCP port open to every local user.

**The tools** (`crates/hearth-control/src/tools/desktop.rs`):
- `desktop_look` (status, windows, snapshot, find, get; Inside, no change,
  replay safe), `desktop_act` (start, stop, launch, click, select, toggle,
  type, set_value, focus, scroll_to, press; Inside, changes, never replayed:
  ask mode holds it), `desktop_wait` (a window or text, at most 60 s; it does
  not replace the latest snapshot).
- `[tools] desktop_driver` names the command run on the machine; without it
  the tools are not offered. Like `integration_run`, they are not built-in,
  so the configuration digest does not change.
- Offered only to threads whose starter owns the machine (a `machine_grants`
  owner row, `Thread::starter_owns_machine`): the desktop runs as the owner
  (choice 2).
- Every agent value is one quoted argument to the driver. The driver's JSON
  reply is the result; an action whose reply is lost, unreadable or
  `uncertain` needs reconciliation, never a retry; one refused before
  anything was sent is a plain error.

**Checks**, on hearthtest after rebasing onto `slice-2/control-plane`
`31b1ebf`:
- `desktop_tools` 8 passed (one runs the real script against a stand-in
  guest: quotes, `$(id)`, backticks and `rm -rf ~` reach the driver as one
  argument each); `integration_tools` 9, `configuration_reload` 7,
  `thread_tools` 41, `eval_configuration` 1 passed.
- `hearth-desktop`: 8 rule tests and 5 live tests, two runs, all passed after
  the accessibility bus change (eight live runs in a row without a failure).
- clippy `-D warnings` clean on both crates.

**Red proofs**, each caught: `desktop-tools-only-for-machine-owner`,
`desktop-lost-action-is-uncertain`, `desktop-act-waits-in-ask`;
`integration-run-offered-only-with-a-factory` and
`render-tool-offered-only-with-a-renderer` were remade for the new block in
`Threads::specs`.

**Not built:** a "this machine has a desktop" signal (the driver answers
`NO_SESSION` until `desktop_act start`), the NixOS desktop module, the side
panel and live view (phase 3), take over (phase 4), screenshots for the model
(phase 5).

## As built: phase 3 (2026-10-31)

**3a, the side panel** (`da097f2`, record in
`docs/verification/side-panel-2026-10-31/`): Files, Agents, Tasks and
Artifacts tabs, a rail of tab icons when closed, a resizable width kept per
browser, and a wider conversation (the Hearth profile's reply width 880 px).

**3b, the live view:**
- `hearth-desktop vnc` copies stdin and stdout to the session's 0600 VNC
  socket, unbuffered, with plain reads and writes; with no desktop it writes
  the usual JSON error to stderr and nothing to stdout. It first used
  `std::io::copy`, which on Linux splices between a pipe and the socket:
  reading the AF_UNIX socket that way delivered nothing, and the live test
  hung for an hour until its processes were killed. The test now reads the
  greeting with a 10 s limit, and red proof `desktop-vnc-relay-delivers-bytes`
  (the `io::copy` back) fails in 12 s.
- `GET /api/v1/threads/{id}/desktop` (WebSocket): the viewer must be allowed
  to view the thread, the thread's starter must own the machine, and the
  thread must be offered the desktop tools. The relay runs
  `exec <desktop_driver> vnc` on the machine as the starter (a noted
  certificate, `desktop-view=<thread>`, through `terminal::exec`, which shares
  `ssh_to` with `terminal::forward`), at most 16 views at once, rechecking the
  viewer's right every second.
- View-only is enforced by the relay (`desktop_view::ViewOnly`): it accepts
  RFB 3.8 with security `None`, forces the shared flag, passes pixel format,
  encodings and update requests, drops key, pointer and clipboard messages,
  and closes on anything else. A machine with no running desktop closes the
  view with code 4004, "no desktop is running on the machine".
- The Desktop tab (shown only when the thread is offered `desktop_look`)
  draws with Hearth's own view-only RFB client (`src/desktop/rfb.ts`: Raw,
  CopyRect and desktop resize, 32-bit pixels), with Reconnect. No VNC
  library was added. Raw encoding is heavy (about 4 MB for a full
  1280×800 frame); a compressed encoding is later work.

**Checks** on hearthtest: `desktop_view` 6 passed (the filter byte by byte;
refusals; a stand-in driver on the test machine receives the handshake and
an update request but not a key; someone outside the team is refused 403; a
thread without the desktop tools is 404; no desktop closes with 4004),
`desktop_tools` 8, `previews` 8 (after the `ssh_to` split), `thread_tools`
41; clippy clean on both crates. Console: tsc clean, vitest 63 files, 522
tests (`tests/rfb.test.ts` 5 new; the Desktop tab appears only with the
desktop tools), oxlint clean on the changed files, `vite build`.

Driver: 8 rule tests and 7 live tests (the two new: `vnc` relays Xvnc's own
greeting; with no desktop, stderr says `NO_SESSION` and stdout stays empty)
passed; clippy clean.

**Red proofs**, each caught: `desktop-view-drops-input`,
`desktop-view-needs-the-right-to-view`, `desktop-vnc-relay-delivers-bytes`;
`console-question-replaces-approval` was remade for the new lines in
`ThreadView`.

**Not covered:** a live view of a real desktop through a real control plane
(the parts were each checked: the driver's `vnc` against Xvnc, the relay
against a stand-in, the client against recorded bytes); the live view's
look was not screenshotted.
