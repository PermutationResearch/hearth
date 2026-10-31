# `expose_port`, slice 3 of machine-aware tools — 2026-10-31

Branch `feat/expose-port`, from `slice-2/control-plane` `57d1212`. Plan:
[machine-aware-tools.md](../../plans/machine-aware-tools.md), slice 3
([as built](../../plans/machine-aware-tools.md#slice-3-as-built-2026-10-31)).
Host: `hearthtest` (Lima, Ubuntu 26.04 aarch64), PostgreSQL from the VM,
OpenSSH's sshd for the test machine. Builds: `cargo test --release -j1` with
`profile.release.package.hearth-control.opt-level=0`, target `~/hearth-target`.

## The spike

Run first, by another session on hearthtest (script `~/sshw-spike.sh`
there): a throwaway pool, `hearth-host` 0195d39, an Ubuntu 24.04 machine
started with account `alice`, SSH as `alice` with a short-lived user
certificate (never root).

- `ssh -W 127.0.0.1:8765` to a Python HTTP server on the guest's loopback:
  200 with the full body.
- `ssh -L` over one session: three requests in a row answered.
- A forward to a Unix socket owned by `alice` (mode 0600) worked.
- The guest's sshd leaves `AllowTcpForwarding` at its default; Hearth writes no
  `ForceCommand`; `/etc/hearth/login-shell` runs only commands, so forwarding
  channels never pass through it.
- One first-run `ssh` that started a background listener hung about 40
  minutes and did not reproduce. The proxy bounds connecting (45 s) and
  waiting for a response (120 s).

So the plan's route stands: no host-side fallback.

## Tests

[`test-runs.log`](test-runs.log).

| Suite | Result |
|---|---|
| `hearth-control --test previews` (new) | 8 passed |
| `hearth-control --lib previews::` (new unit tests) | 3 passed, after a fix (below) |
| `migrations` 9, `approval_rules` 20, `console_api` 12, `http_auth` 8, `tool_replay` 7, `eval_configuration` 1, `thread_tools` 40 | all passed |
| Console: `tsc --noEmit`, `tsc --noEmit -p e2e`, `vitest run` | clean, clean, 61 files with 511 tests passed |

The unit test `a_site_keeps_its_port_and_refuses_what_a_browser_would`
failed on its first run. `Site::new` meant to refuse a `public_url` whose
host is itself a preview host, but checked it with `token_of`, which returns
early for the console's host, so the check never fired. It now checks with
the domain match alone.

`cargo clippy -j1 -p hearth-control --all-targets -- -D warnings`: one
`result_large_err` (the access check returned a whole `Response`); it now
returns the refusal's text. Clean after.

The plan's rows for this slice:

| # | Test |
|---|---|
| T9 | `a_preview_never_hands_the_guest_hearths_cookies`: the guest's server receives the page's own cookie, not `hearth_session` or the preview cookie, nor `Authorization` that is a Hearth session; an app's own `Authorization` passes; the guest cannot set the preview cookie; `Host: localhost:<port>` |
| T10 | `previews_are_refused_off_their_host_and_after_expiry_or_revocation`: the console's host never proxies; one preview's cookie opens no other; a revoked preview (from the console's API, journaled as `port.revoked`) and an expired one go back to the console, which answers 410 |
| T11 | `a_removed_member_loses_their_previews_at_once`: a viewer opens it, is removed from the team, and is refused (403) at the next request; nothing reaches the guest |

Also: `the_call_returns_the_preview_link_and_the_journal_shows_it`,
`ask_mode_waits_before_a_port_is_opened`,
`without_a_preview_domain_the_tool_is_not_offered`,
`an_entry_code_works_once_and_only_on_its_own_preview` (and the console sends
a signed-out browser to sign in), and
`a_websocket_reaches_the_guest_through_the_preview` (the router served on a
real socket; a WebSocket upgrade relayed both ways to a guest echo server).

The tests reach every machine through one local sshd, so the "guest" server
is a listener on the test host's loopback reached through
`ssh -W 127.0.0.1:<port>` exactly as a guest's would be.

## Red proofs

[`red-proofs.log`](red-proofs.log). Each defect applied in the VM copy, the
guarding test run, the defect reverted; each caught with a panic in
`tests/previews.rs`:

| Proof | Defect |
|---|---|
| `preview-never-forwards-hearth-cookies` | every cookie forwarded |
| `preview-cookie-opens-only-its-preview` | the session lookup ignores which preview host it is on |
| `preview-refused-after-expiry` | the expiry check dropped |
| `preview-refused-after-revocation` | the revocation check dropped |
| `preview-rechecks-access-per-request` | the per-request `ViewMachine` check dropped |
| `preview-entry-code-works-once` | a used code accepted again |

`preview-rechecks-access-per-request` was regenerated after the clippy fix
changed the line it patches, and replayed again: caught.

## Not done

- The real-host check: a browser loading a Vite dev server through a preview,
  with hot reload, on a real machine. Not run.
- Keep-alive: how many upstream connections a page opens. Not measured.
- The tailnet mode of choice 6 (one preview host name for all previews,
  routed by path). Not built: with no `[preview] domain` the tool is not
  offered, as on the tailnet instance today.
- Not run: the whole `hearth-control` suite (Mac disk).
