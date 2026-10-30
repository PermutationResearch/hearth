# Visuals: the last proofs — 2026-10-29

An owner review accepted the shape of the visuals work (agent-drawn SVG,
Mermaid, charts and `html_render` pages, all inert in the console) and asked
for four things before calling it done:

1. Chromium's sandbox for snapshots shown confined at the path a real host
   uses, not only with a profile in the repo.
2. `scripts/smoke-visuals.sh` actually run.
3. A red proof that sanitization and network denial cannot be bypassed.
4. Snapshot links in the theme's colour, not the browser's blue.

Items 1, 3 and 4 are done here. Item 2 is **not run**; see the end.

Source: branch `feat/visuals-proofs` off `slice-2/control-plane` `1fc621c`.

## 4. Links take the theme's colour

`renders.rs`'s theme base stylesheet now colours `a` with `--foreground`,
underlined in `--input` (the console's `--border-strong`), darker on hover,
as the console's own links are. A page's own link styles still win, since
they come after the theme. The theme test checks the rule; the mutation
below removes it.

## 3. Red proofs

Four committed mutations (`tests/mutations/`). Each check must pass on the
clean tree and fail with the defect applied, with its `expect` matched.

| Mutation | Defect | Guard that turns red | Where it ran | Result |
| --- | --- | --- | --- | --- |
| `render-snapshot-never-keeps-a-script` | `"script"` added to `HTML_TAGS`, which the ammonia allowlist and the independent second check share, and dropped from `DROPPED_WITH_CONTENT`: one list edit that defeats both layers | `scripts_and_their_text_are_gone` | fcnest, `regression-mutation-check.sh` | CAUGHT |
| `render-snapshot-links-take-the-theme` | the theme's `a {}` rule removed | `a_page_is_drawn_with_its_schemes_theme_and_d3_only_where_it_asks` | fcnest, `regression-mutation-check.sh` | CAUGHT |
| `render-snapshot-csp-stops-loads` | `STATIC_CSP`'s `img-src data:` widened to `img-src * data:` | P3 "with the sandbox and the CSP, nothing runs and nothing loads" in `e2e/static-render.spec.ts`, which reads the CSP from `renders.rs` and loads a hostile snapshot in Chrome | Mac, Google Chrome, `regression-mutation-check.sh` | CAUGHT |
| `console-pictures-only-as-images` | a picture shown as inline SVG (`dangerouslySetInnerHTML`) instead of a `data:` image | new test "is only ever an image, so its script cannot run and its links cannot load" in `tests/markdown.test.tsx` | Mac, Vitest, the check's command applied by hand | CAUGHT: "no SVG in the page's own DOM" |

`logs/rust-proofs.log` has the fcnest replay. The Mac runs' output is not
saved (the scratch directory was cleared by a reboot); their results are
in the table. The picture check calls `scripts/lima-dev.sh npm`, like the
other console checks, but this fcnest (re-created on 10-29) has no Nix or
Node for it, so it was run with the same `vitest -t` filter on the Mac.
The CSP check runs on the Mac by design: the VM has no browser.

Also on the Mac: P3's four cases passed in Chrome, and both picture tests
passed.

What already guarded the rest, unchanged: the frame's sandbox
(`console-static-frame-grants-no-scripts`), the NixOS unit's no-network
settings (`render-unit-has-no-network`), the sanitizer's allowlist, URL
filter and fixed point (`render-snapshot-*`), and the recheck when a
snapshot is served.

## 1. The sandbox at a real host's path

**Host:** the live `hearth` Lima VM (Ubuntu 26.04, systemd 259,
`kernel.apparmor_restrict_unprivileged_userns = 1`), the owner's always-on
instance. Owner's choice: verify, then remove. `hearth-control` and its
config were not touched.

**Chromium:** Debian `chromium-headless-shell` and `chromium-common`
156.0.8078.73-1~deb13u1 (arm64, trixie-security), `libjpeg62-turbo`,
`libflac14`, `libopenh264-8`, `libharfbuzz0b` and `libharfbuzz-subset0`
from Debian trixie, each `.deb`'s SHA-256 checked against its `Packages`
index (`logs/chromium-stage.log`; the index signatures were not checked,
no Debian keyring). The libraries Ubuntu has came from Ubuntu's archive
with `apt-get download`; on the live VM `libfontconfig1` was added the
same way. Staged by `stage-chromium-root.sh` in fcnest, unpacked with
`dpkg-deb -x`, nothing installed by apt.

**Renderer:** `hearth-render-page` release-built in fcnest from this branch,
SHA-256 `99553fef…84537`, glibc-dynamic (built on Ubuntu 24.04).

**How:** `tests/render-egress/host-path.sh` (new). Unlike `proof.sh`, which
uses runtime units and a profile under `/run`, it installs as
`deploy/systemd/README.md` says:
- Chromium at `/opt/hearth-render/chromium`;
- `hearth-render-page` in `/usr/local/bin`;
- the committed `hearth-render.socket` and `hearth-render@.service` in
  `/etc/systemd/system`, unchanged, plus a drop-in naming Chromium's path,
  its libraries and fonts (`live-host/drop-in-chromium.conf`);
- the profile in `/etc/apparmor.d/hearth-render-chromium`, loaded with
  `apparmor_parser -r` (`live-host/apparmor-profile`);
- a `hearth` group for the socket, made for the run because this host had
  none.

Each draw sends `tests/render-egress/hostile.html` and `scheme.html` through
`/run/hearth-render/render.sock`, with a listener on the host's address and
`tcpdump` on that port and DNS.

| Draw | Profile | Unit | Result |
| --- | --- | --- | --- |
| `no-profile` | not loaded | as committed | Chromium refused: "No usable sandbox!" |
| `profile` | loaded | as committed | drawn; listener **0**, packets **0**, DNS **0**; every request failed; light saw light, dark saw dark, height 658 |
| `profile-net` | loaded | the three no-network settings reset by a drop-in | drawn; listener **10**, packets **73**, DNS **18**; fetch and XHR reached the listener |

So, at the path this host would use:
- without the profile Chromium cannot start its sandbox, and refuses to run
  without it;
- with the profile it starts (Chromium does not run unsandboxed unless
  told), and the unit keeps the page off the network;
- the probe still sees egress when the unit's settings are removed.

`live-host/summary.txt` holds two runs. The first (top) failed before
drawing, because the staged root lacked `libfontconfig.so.1`, which fcnest
has but this host does not; it was cleaned up and rerun. The second is the
table above. `page-log.txt` and the JSON replies are from the second run.

**Afterwards:** `/opt/hearth-render`, the binary, units, drop-ins, profile
(0 `hearth-render` profiles loaded) and the `hearth` group were gone, and
the staging directory was deleted. `hearth-live-control` and
`hearth-live-dex` were active and `/readyz` returned 200.

**Incident.** The first copy of the 600 MB Chromium root into the VM, at
23:30, coincided with the LaCie dropping (both `/Volumes/LaCie` and
`/Volumes/HearthVM` unmounted, the VM's hostagent left running without its
disk). With the owner's OK the VM was recovered the 10-28 way: TERM on the
hostagent (it exited in 30 s), `hdiutil detach` of the stale image,
`start-hearth-vm.sh`; READY at 23:50, `/readyz` 200, no failed Hearth
units, `zpool status -x` healthy. The retry streamed the root compressed
(188 MB) through a 10 MB/s throttle in the guest, and `host-path.sh`
installs Chromium with hard links, so nothing wrote 600 MB at once again.
The LaCie stayed up.

## 2. `smoke-visuals.sh`: passed 2026-10-30 (first owed, see below)

It needs a Linux host with ZFS, Firecracker and its jailer, a guest kernel
and rootfs, Dex, Postgres, release builds of Hearth, Node and Playwright,
and the 16 GiB e2e budget. fcnest was re-created on 10-29 (Ubuntu 24.04)
without ZFS, Firecracker, the kernel and rootfs, or Dex. Copies of those
are staged on the LaCie (`/Volumes/HearthVM/staging/`), and Node and the
Chromium root are staged in fcnest's `~/visuals-stage`, but making fcnest a
host means installing system packages and running a host setup there,
which needs the owner's OK. Playwright also has no browser in the VM; the
staged Chromium could be passed as its executable. The smoke remains
**rewritten but never run**.

**Update 2026-10-30: attempted on fcnest, blocked by systemd 255.** fcnest
was made a host (Firecracker and jailer, tun/zfs/vhost_vsock, the fixed
appliance from the gunzipped 24.04 kernel, `hearth.slice`, Dex, the
Chromium root, Node 24.22.1, `/etc/hearth/host.env` plus
`/etc/hearth/filesystem-runtime` as on the live host) and given a release
build of `integrate/final-2026-10-30` (2c4fb8e). The run reached
`image import`, and the filesystem helper's `systemd-run` refused its own
unit: `Unknown assignment: PrivatePIDs=yes`. `PrivatePIDs=` needs systemd
257; Ubuntu 24.04 ships 255. No e2e smoke can import an image there.

Two script changes came out of the attempt: Playwright drives the staged
Chromium (`HEARTH_E2E_CHROME`), and `HEARTH_E2E_RENDER_BASE` puts the
renderer's ~600 MB root on disk when `/run` is a small tmpfs (fcnest's is
391 MB and filled to 0 bytes). The failed import left a 192 KiB e2e pool
and root (`hearthe2ec6d917…`) in fcnest; per `hearth-host`, `filesystem
reconcile` runs only after a host reboot.

The smoke still needs a systemd 257+ host: the live `hearth` VM (Ubuntu
26.04, systemd 259) or a 26.04 test VM.

**Passed 2026-10-30, 12/12, on a systemd 259 host.** `hearthtest` (Lima,
Ubuntu 26.04, kernel 7.0, nested KVM, 4 GiB) with release binaries of
`2c4fb8e`, the staged Chromium root, `--chromium-sandbox apparmor` and
`HEARTH_E2E_RENDER_BASE=/var/lib`. Playwright: phone 4 passed (18.3 s),
desktop 4 passed (18.0 s). Every smoke check passed: pictures drawn while
the reply streams; SVG and diagram replies stored whole; `html_render`
offered; both pages stored, drawn light and dark at both widths (8
snapshots) and shown as still pages; no snapshot kept a script; d3 drew the
bars; the page could not reach the network from the renderer; tables are
charted. The host needed `libfontconfig1` for the staged Chromium (the live
host needed it too: run `ldd` on each target).

