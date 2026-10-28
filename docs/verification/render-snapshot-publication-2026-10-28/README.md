# Render snapshots: publication and serving (P4, P5) — 2026-10-28

Source: branch `feat/render-snapshots`, rebased onto `slice-2/control-plane`
`630cba8`, in the commit that adds this record. This is step 3 of
[HTML previews as static snapshots](../../plans/html-render-static-snapshots.md),
proofs P4 and P5.

The rebase gave steps 1 and 2 new commit ids. Their records name the old
ones:

| Old | New |
| --- | --- |
| `fdcce0b` | `1a748e3` |
| `e886e86` | `aa58367` |
| `ae86eef` | `44f52b3` |
| `8afd833` | `486c7f5` |
| `8c42b26` | `d325bb4` |

Only `tests/mutations/README.md` conflicted.

## What changed

- **Migration 0071** (`thread_render_snapshots`): one cleaned snapshot per
  page and scheme. It is append-only, and it is a redaction store. 0070 is
  `feat/subagent-wake`'s, which is not merged yet.
- **`html_render` is offered only with a renderer** (`[render] socket`;
  NixOS sets it with `render.enable`). Without one the first trim's verdict
  stands and the tool stays unoffered.
- **Publication** draws each scheme with its own theme and cleans each
  drawing. It keeps the page, both snapshots and `render.shown` in one
  transaction, or keeps nothing and tells the agent why.
- **`GET /api/v1/renders/{id}?scheme=light|dark`** serves the snapshot as
  `text/html` under `renders::STATIC_CSP`, after checking it again. A page
  with no snapshot, or one that fails the check, is served as inert
  `text/plain` source, as before.

## How it was run

- macOS, plain rustc outside the ra-jit wrapper.
- The build target and a private PostgreSQL 16 cluster (the test
  database) sat on a LaCie sparsebundle, because the Mac's data volume had
  3.2 GiB free.
- The renderer was a stand-in on a Unix socket in the tests
  (`tests/renders.rs::fake_renderer`), speaking `hearth-render`'s wire
  format. It draws (echoes the page, 300 px light and 340 px dark), refuses,
  or never answers. The real renderer in its unit is P1's
  ([record](../render-egress-2026-10-28/README.md)).
- Clippy, `-D warnings`, `--all-targets`, on `hearth-control`, `hearth-render`
  and `hearth-render-sanitize`: clean.

## Results

| Suite | Result | Log |
| --- | --- | --- |
| `renders` (as the schema owner) | 9 passed | `logs/suite-renders.log` |
| `renders` (as `hearth_app`, the serving role) | 9 passed | `logs/suite-renders-hearth_app.log` |
| lib unit tests | 58 passed | `logs/suite-hearth_control.log` |
| `migrations` | 9 passed | `logs/suite-migrations.log` |
| `p0_access` | 7 passed | `logs/suite-p0_access.log` |
| `console_wallet_provider` | 5 passed | `logs/suite-console_wallet_provider.log` |
| `redaction_runs` | 10 passed | `logs/suite-redaction_runs.log` |
| `redaction_scan` | 10 passed, **2 failed on macOS** | `logs/suite-redaction_scan.log` |

The two `redaction_scan` failures are
`a_threads_secrets_become_exact_markers_wherever_they_were_copied` and
`a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind`.
- Cause: both fixtures run a command on the machine through
  `/usr/bin/setpriv`, which exists only on Linux. Each log shows
  `no such file or directory: /usr/bin/setpriv`, then an assertion on that
  command's output.
- They were not run on Linux for this change.
- The stores test that holds `STORES` and `redaction_stores` together
  passed, as did `the_marker_lets_only_a_stores_text_columns_change`.

What the new `renders` tests show:

- **P4, success.** One page is drawn twice, at 728 px:
  - each drawing carries only its scheme's colours;
  - one `thread_renders` row, two snapshots and one `render.shown` are
    written, with `static: true` and `heights {light: 300, dark: 340}`;
  - each scheme is served as `text/html` with the static CSP, no script,
    no `onclick`, and links with `target="_blank"`;
  - `scheme=purple` is a 400;
  - updating a snapshot is refused as append-only.
- **P4, failure.** A renderer that refuses, or that does not answer within
  the timeout, leaves no page, no snapshot and no event. The tool result
  quotes the reason.
- **P5.** A page from before snapshots is still served as `text/plain`
  with the old CSP, and still needs the viewer's authority. Without a
  renderer, the tool is not offered, and a stray call keeps nothing.
- **Serving check.** A snapshot written past the sanitizer, with an
  `onclick`, is served as the source as text, not as HTML.

## Red proofs

Each was run green on the tree, red with its `defect.patch`, then reverted;
every file was byte-identical afterwards. Logs are in `logs/`.

| Proof | Defect | Red run |
| --- | --- | --- |
| `render-page-kept-only-after-it-is-drawn` | Keep the source before drawing, as before snapshots | `a_page_the_renderer_refuses_keeps_nothing`: 1 `thread_renders` row, expected 0 |
| `render-snapshot-rechecked-when-served` | Serve a stored snapshot without checking it | `a_stored_snapshot_that_fails_the_check_is_served_as_source`: the `onclick` snapshot came back as HTML |
| `render-tool-offered-only-with-a-renderer` | Offer `html_render` with no renderer | `without_a_renderer_html_render_is_not_offered_…`: the tool was offered |

Their `check` scripts are the VM form (`scripts/lima-dev.sh`) and were not
replayed there; the runs above used the same selectors on macOS.

## Not run, or open

- Linux: none of these suites. In particular the two `setpriv` cases, and
  the renderer and control plane together on one host with the real unit.
- The console (step 4). Until then, `HtmlRenderFrame.tsx` still asks for
  `?policy=inert-v1`, with no scheme, in a frame with `sandbox=""`. So a
  new page shows as its light snapshot even in dark mode, and its links do
  not open, because the frame allows no popups. It is also captioned
  "Historical HTML source". That is stricter than intended, not looser.
  P3 and P6 belong to step 4.
- The first trim's eval verdict was taken with `html_render` unoffered.
  Offering it again where a renderer runs adds its description (about
  1,500 characters) to every such thread's tools; that trade has not been
  re-measured.
- Chromium's own sandbox under the unit (from P1) is still open.
