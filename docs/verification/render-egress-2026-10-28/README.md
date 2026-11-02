# Render snapshots: the renderer has no network (P1) — 2026-10-28

Historical checkpoint: the following branch and disabled-tool statements describe this proof, not the later `66e8730` source, where the renderer is wired. Deployment of that later source is not established.

Source: branch `feat/render-snapshots`. The renderer and units are commit
`8afd833`; the colour-scheme fix and this proof come in the commit that adds
this record. This is step 2 of
[HTML previews as static snapshots](../../plans/html-render-static-snapshots.md),
proof P1. `html_render` stays disabled; nothing in `hearth-control` calls
the renderer yet.

## Claim

A page drawn by `hearth-render@.service` reaches nothing on the network,
whatever its scripts try. Each of the unit's three settings
(`PrivateNetwork=yes`, `RestrictAddressFamilies=AF_UNIX`, `IPAddressDeny=any`)
is enough by itself.

## How it was run

`tests/render-egress/proof.sh VARIANT`, as root in `fcnest`. This is Ubuntu
26.04.1, systemd 259, aarch64, and the Mantis thread's candidate disk.

- **Units.** The committed `deploy/systemd/hearth-render.socket` and
  `hearth-render@.service` were installed as runtime units under
  `/run/systemd/system`, as `hearth-render-proof.socket` and `@.service`.
  Only these were changed: the socket path, the socket's group (`root`, the
  client), the binary and Chromium paths, `LD_LIBRARY_PATH` and
  `FONTCONFIG_FILE` for the private Chromium, and
  `HEARTH_RENDER_NO_SANDBOX=1` (below). Each variant's exact unit is in
  `<variant>/unit.service`.
- **Binary.** `hearth-render-page`, built on macOS as a static
  `aarch64-unknown-linux-musl` release binary, SHA-256 `17bce1cc…b767c`.
  The guest's copy hashed the same.
- **Chromium.** Debian's `chromium-headless-shell` and `chromium-common`
  156.0.8078.47-1~deb13u1 (arm64) from security.debian.org. Ubuntu 26.04
  ships Chromium only as a snap.
  - Both `.deb` SHA-256 sums matched Debian's `Packages` index. The index's
    own signature was not checked: the guest has no Debian keyring.
  - The libraries the guest lacked came from Ubuntu's archive with
    `apt-get download`.
  - `libjpeg62-turbo` 2.1.5-4 came from Debian main, its SHA-256 matched
    that index. Ubuntu's `libjpeg.so.62` is libjpeg6b, which lacks
    `jpeg_crop_scanline`.
  - All of it was unpacked with `dpkg-deb -x` into a private directory.
    Nothing was installed in the guest.
- **What tried to get out.** A listener on the guest's own address
  (192.168.5.15:47811) logged every TCP connection and UDP datagram.
  `tcpdump -i any` recorded that port and DNS. `hostile.html` tried:
  `fetch`, XHR, WebSocket, EventSource, `sendBeacon`, an `<img>`, a CSS
  `url()`, `preconnect`, `dns-prefetch`, a fetch to a fresh hostname, and an
  `RTCPeerConnection` with that port as its STUN server.
- **Colour scheme and height.** `scheme.html` reports the colour scheme the
  page saw and has 600 px of content.

## Results

| Variant | Listener | Packets on 47811 | DNS naming the probe | What the page saw |
| --- | --- | --- | --- | --- |
| `green` (as committed) | 0 | 0 | 0 | every request failed; WebRTC never finished gathering |
| `none` (all three removed: the red run) | **8** | **71** | **18** | `fetch: ok opaque`, `xhr: ok 200` |
| `only-private-network` | 0 | 0 | 0 | every request failed |
| `only-address-families` | 0 | 0 | 0 | every request failed |
| `only-ip-deny` | 0 | 0 | 0 | the hostile page timed out after 20 s: packets are dropped, so requests hang |

In the red run the listener logged `GET /fetch`, `GET /xhr`, `GET /img`,
`GET /ws`, `POST /beacon`, `GET /css` and `GET /events` over TCP. It also
logged one 20-byte UDP datagram, WebRTC's STUN binding request; CSP never
blocked that channel, which is how the 10-18 review found the hole. The
capture shows 18 DNS packets naming the probe host. So the proof can see
every channel it claims to block.

In every variant, the page drawn light saw `light` and the page drawn dark
saw `dark`, height 659 (600 px plus the page's margins).

During a render the instance ran as `hearth-render-proof`, UID 62800, a
dynamic user (`ps` during a run). The journal's `UID 0` on each instance is
the connecting client, not the renderer.

Each variant's logs, capture, reply and unit are in its directory here.

## Found and fixed while running it

- **`--force-dark-mode` does not set `prefers-color-scheme`** in headless
  Chromium 156. The first green run drew "dark" as light. The renderer now
  passes `--blink-settings=preferredColorScheme=0` (dark) or `=1` (light).
  Run directly against `scheme.html`, those flags gave dark and light, and
  `--force-dark-mode` gave light.
- **The eval check crashed instead of failing** when a setting was deleted
  rather than set to false. It now reads each setting with `or`.
- **`deploy/nixos/flake.lock` lacks the `hearth-scripts` input.** This is
  older than this work. A first `nix eval` writes it into the flake
  directory while evaluating, and nix stops with "the contents have changed".
  The check uses `--no-write-lock-file`. The lock itself is left for its
  owner to refresh.

## Chromium's own sandbox did not start

Ubuntu 26.04 sets `kernel.apparmor_restrict_unprivileged_userns=1`. Under
it, Chromium stopped with "No usable sandbox!". Every run above therefore
used `HEARTH_RENDER_NO_SANDBOX=1`, and the systemd unit was the only process
boundary around the page. That does not change this proof, which is about
the network. It matters for production:

- **NixOS** allows unprivileged user namespaces by default, so Chromium's
  sandbox should start there. **Not verified.**
- **On Ubuntu**, the way to keep Chromium's sandbox is an AppArmor profile
  for the Chromium binary that grants `userns`. Not written.

## NixOS

`deploy/nixos` evaluates with the renderer enabled. `nix eval
--no-write-lock-file .#evalChecks.aarch64-linux` on macOS gives
`{"checked":17,"failures":[],"ok":true}`.

Red proof `tests/mutations/render-unit-has-no-network` deletes
`PrivateNetwork = true;`. The check then reports `"control: the renderer has
no network and only the control plane may call it"` and exits 1. Without the
defect it exits 0.

## Not run

- Chromium's sandbox inside the unit, on NixOS or with an AppArmor profile.
- `pkgs.chromium` (full Chromium in `--headless` mode). This proof used
  Debian's `chromium-headless-shell`. The boundary is the unit's, not
  Chromium's, but the dark-mode flag and `--dump-dom` behaviour should be
  checked again with the production binary.
- Steps 3 to 5: storing, serving and showing snapshots.

## Clean-up

The runtime units were removed and `systemctl daemon-reload` run after each
variant. Five failed instance records were cleared with `reset-failed`:
four from the two early runs that failed (the missing libjpeg symbol, then
the sandbox; two requests each) and the `only-ip-deny` timeout.
`~/render-proof-2d3ea2b3` and `/run/hearth-render-proof` were removed in the
guest after this record was copied out.
