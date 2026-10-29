# Render snapshots on Linux — 2026-10-28

Source: branch `feat/render-snapshots` at `0c1083b` (`git archive` of a
clean tree), plus the `APPARMOR_USERNS` mode added to
`tests/render-egress/proof.sh` in the commit that adds this record. This
covers what the earlier records left for Linux
([plan](../../plans/html-render-static-snapshots.md)).

## Where

- **Host.** `fcnest`: Ubuntu 26.04.1, systemd 259, aarch64, 4 GiB. Its use
  was handed over by the session that held it, with the live `hearth` VM
  stopped; `hearth` was restarted afterwards and `/readyz` returned 200.
- **Build.** The toolroot's Rust 1.93.1 and gcc, PostgreSQL 18 in a private
  cluster, own cargo home, `-j1`: 5 min 47 s.
- **Chromium.** Debian `chromium-headless-shell` and `chromium-common`
  156.0.8078.47-1~deb13u1, the same as P1, downloaded again with the
  owner's OK. The sha256 of all three `.deb`s (with `libjpeg62-turbo`)
  matched Debian's indexes (`logs/chromium.log`). It was unpacked
  privately with the libraries from Ubuntu's archive (none missing), and
  deleted afterwards.
- **Renderer.** `hearth-render-page`, the static musl binary P1 used
  (SHA-256 `17bce1cc…`); `crates/hearth-render` is unchanged since.

## Chromium's own sandbox under the unit

Ubuntu 24.04 and later set `kernel.apparmor_restrict_unprivileged_userns=1`,
so Chromium cannot create the user namespaces its sandbox needs. P1
therefore ran with `--no-sandbox`. This time the unit ran as committed,
without `HEARTH_RENDER_NO_SANDBOX`.

`proof.sh` with `APPARMOR_USERNS=1` loads, for that run only, this profile
from `/run` and removes it at the end:

```
abi <abi/4.0>,
include <tunables/global>
profile hearth-render-chromium <chromium-headless-shell path> flags=(unconfined) {
  userns,
}
```

That is the same shape as Ubuntu's own profiles for browsers. It grants
user namespaces to that one binary and confines nothing else.

| Run | Profile | Variant | Result |
| --- | --- | --- | --- |
| `sandbox-red` | none | green (all three no-network settings) | Chromium refused to start: "No usable sandbox!" |
| `sandbox-green` | loaded | green | drawn; listener 0, packets 0, DNS 0; every request failed; light saw light, dark saw dark, height 659 |
| `sandbox-net-red` | loaded | none (all three removed) | listener **8**, packets **71**, DNS **18**: the same as P1's red run |

So:
- Chromium's sandbox needs exactly this grant on Ubuntu, and it starts with
  it. Chromium refuses to run unsandboxed unless told to, so a drawing in
  `sandbox-green` is a sandboxed one.
- The unit's settings keep the page off the network with the sandbox on.
- The proof still sees egress when they are removed.

Afterwards `aa-status` listed no `hearth-render` profile, and no test unit
was left in `/run/systemd/system`.

## The suites

| Suite | Result | Log |
| --- | --- | --- |
| `renders` (schema owner) | 9 passed | `logs/suite-renders.log` |
| `renders` (`hearth_app`) | 9 passed | `logs/suite-renders-hearth_app.log` |
| `migrations` | 9 passed | `logs/suite-migrations.log` |
| `redaction_scan` | **12 passed** | `logs/suite-redaction_scan.log` |

The two `redaction_scan` cases that failed on macOS, for want of
`/usr/bin/setpriv`, pass here:
`a_threads_secrets_become_exact_markers_wherever_they_were_copied` and
`a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind`.

## Drawing with Linux Chromium (P6)

`tests/render_samples.rs` ran against the Debian Chromium, without its
sandbox and outside the unit. This run is about drawing, not isolation, and
the samples make no requests. It passed (`logs/samples.log`), so:
- every d3 transition ran to its end (animation frames on timers);
- each chart's last bar ends inside the width it was drawn at, 728 and 320.

Heights are within 1 px of the macOS drawings (fonts): chart 295/295,
dashboard 324/487, diagram 194/89 (728/320).

Unlike headless Chrome on macOS, `chromium-headless-shell` honours the
window width. A probe at `--window-size=320`, 500 and 728 gave `innerWidth`
320, 500 and 728. The width `page_for` sets on the page is harmless here
and keeps the two the same.

The Linux drawings were then shown in the console's frame under the static
CSP, with Chrome on the Mac (`e2e/static-render.spec.ts`): 10 passed,
including P3's four cases (`logs/static-render-spec.log`). The 18
screenshots are in `screens/`. Desktop, phone and full screen look as they
did with the macOS drawings.

## Not run, or open

- **The production Chromium path.** The profile was tested with the staged
  binary's path. A host needs it written for its own Chromium binary;
  `deploy/systemd/README.md` says so.
- **NixOS.** NixOS allows unprivileged user namespaces by default, so no
  profile should be needed there. Not run.
- **P3 in a Linux browser.** P3 is about the reader's browser, so it ran in
  Chrome on the Mac. The guest has no Node for Playwright.
- **A live control plane with the console**, and the full smoke
  (`smoke-visuals.sh`, which still describes the 10-20 refusal).
