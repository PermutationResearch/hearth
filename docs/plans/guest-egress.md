# Guest egress: the proxy, the route, and the log

**Status:** spec, 2026-11-02. This is the next PR. It is slice 1a/1b of
[agent reach](agent-reach.md), pulled out because the owner made it the
prerequisite for everything else: recipes, page fetching, a browser, and an
agent that can install a package.

**Coordination, 2026-11-03.** PR 1 (the crate) is drafted. PR 2 is parked
until the integration base is frozen. Ownership and constraints agreed with the
Hearth Codex session:

- It owns `Host::with_egress`, the scoped nftables rules and the
  `network_isolation` test. The flag stays `false` until the proxy, the DNS
  listeners, the guest policy and the slot lifecycle work together.
- **No migration number until applied histories are reconciled.** The trees
  disagree: this checkout has `0085_model_first_delta`; the combined branch has
  `0085_improvement_signals` and `0086_app_ingest`; another session holds
  `0086`/`0087` for messaging. Compare `schema_migrations` on the actual
  databases before choosing.
- The published-approvals test is compiling against a checksum-verified
  candidate at one job; that run is theirs, not mine.

**The shape, in one sentence:** a separate root process per host
(`hearth-egress`) accepts an explicit HTTP(S) proxy connection from each
machine's own host-side address, allows only listed host names, resolves and
pins the address it checked, and appends one line per request to a log the
control plane ingests.

Nothing forwards packets. `net.ipv4.ip_forward` stays `0` and the TAP's
forward chain keeps dropping in both directions, so there is no NAT to
misconfigure and no window in which a guest is on the internet.

## What the code does today

| Fact | Where |
|---|---|
| Each machine is one `/30` from `172.30.0.0/16`; `.1` host, `.2` guest; the host brings the TAP up with its own address | `crates/hearth-host/src/net.rs:8,54-60`, `host/network.rs:22-25` |
| The TAP's nftables table drops every forwarded packet in both directions, accepting only the host's SSH and its replies | `crates/hearth-host/src/host/network.rs:88-120` |
| The filter is installed before the address and the link come up; a failure rolls the TAP back | `host/network.rs:12-40` |
| The guest derives its address from its MAC and sets the link up. No DHCP, no default route, no resolver | `images/nixos/guest.nix:42-80` |
| `hearth-host` depends on `serde`, `serde_json` and `sha2` only, and runs as root | `crates/hearth-host/Cargo.toml` |
| Host commands are a fixed table over one JSON request/response on an SSH forced command | `crates/hearth-host/src/main.rs:392-399` |
| The control plane already samples every host every minute | `usage_samples`, `docs/operations/billing.md` |

## Decisions

| ID | Decision | Why |
|---|---|---|
| E-1 | **A separate process**, `crates/hearth-egress`, not code inside `hearth-host` | The host binary is three dependencies of `serde` and runs root. A proxy needs a runtime, per-connection state and its own restart. The repo already keeps one process per concern (`hearth-desktop`, `hearth-render`) |
| E-2 | **Explicit proxy** (environment and policy files), never a transparent redirect | No SNI parsing, no TLS interference, no certificate in the guest, and the log can say what the program was told to use |
| E-3 | **Allowlist by host name**, `CONNECT` on 443 and absolute-URI requests on 80 only | A port allowlist is guesswork; a name allowlist is auditable |
| E-4 | **TLS passes through untouched.** The log records host, port, status, bytes and duration, never the URL inside TLS | Inspecting TLS means a CA in every guest and a class of failure nobody can debug |
| E-5 | **DNS is resolved and pinned by the proxy**, and the connection goes to the address it checked | A name that resolves to `169.254.169.254` or `127.0.0.1` after the allowlist check is the classic bypass |
| E-6 | **The log is a host-local JSONL file**, ingested by the control plane into `egress_requests` | The host has no database path and should not get one; the control plane already polls hosts every minute |
| E-7 | **Attribution is machine and person**, not thread | A proxy cannot see a thread. `thread_events` is per-thread and cannot honestly carry this row |
| E-8 | **A DNS forwarder in the same crate**, one listener per slot | `apt` and `nix` resolve names locally. Forwarding is logged; the allowlist is applied at the proxy, so a denied name is still resolved and still visible in the log. **Replaced 2026-11-03:** the forwarder now answers only allowlisted names; see the [decision log](../decisions/guest-egress.md) |
| E-9 | **Off unless `/etc/hearth/egress.toml` exists.** No file, no listener, no route, no new rule | A host that has not opted in behaves exactly as today, including the browser and page-fetch story |
| E-10 | **Limits per machine:** 64 concurrent tunnels, 200 MiB/min, 1000 DNS queries/min, then refusal | One runaway loop should not exhaust the host's uplink or its file handles |
| E-11 | **The allowlist is operator-only**, but a denial becomes a papercut a team member can propose from, with a one-click approve for the operator. A per-machine allowlist, edited by the machine's owner within an operator cap, is later work | Nobody should wait on a ticket to install a package, and nobody but the operator should widen the host's policy directly |
| E-12 | **`no_proxy` is `localhost,127.0.0.1`** and nothing else. A machine's own `/30` is deliberately *not* exempt | Adding the subnet would let one guest reach another's host-side address without the proxy, which breaks the isolation between people. If two machines must talk, it is an explicit, journaled grant |

## PR 1 — `crates/hearth-egress`, the proxy alone

No root, no guest, no TAP: a library plus a binary that can be run on a
laptop against a loopback target, which is where most of the tests live.

```
crates/hearth-egress/
  src/lib.rs        the crate's own doc and shared bounds
  src/config.rs     the TOML, its validation, and slot_of
  src/allowlist.rs  exact and *.suffix matching
  src/guard.rs      resolve, range checks, pinning
  src/limits.rs     tunnels and bytes per minute
  src/ledger.rs     the daily JSONL file
  src/proxy.rs      CONNECT and absolute-URI handling
  src/main.rs       listeners, signals
```

- **Config** (`/etc/hearth/egress.toml`, root-owned 0600):

  ```toml
  [egress]
  state_dir = "/var/lib/hearth-egress"
  listeners = ["172.30.0.1:3128"]   # one per machine, host side
  max_tunnels = 64                  # defaults shown
  bytes_per_minute = 209715200
  # dns_per_minute arrives with PR 1b, when the resolver listens.

  allow = [
    "crates.io", "static.crates.io", "index.crates.io",
    "registry.npmjs.org", "pypi.org", "files.pythonhosted.org",
    "github.com", "codeload.github.com", "objects.githubusercontent.com",
    "cache.nixos.org", "channels.nixos.org",
  ]
  # Matches the name and every subdomain, e.g. "*.github.com".
  ```

  `deny_unknown_fields` is deliberate: a misspelt key stops the unit with a
  message, rather than silently widening or narrowing the policy.

- **Listener per slot.** One `TcpListener` bound to `<host_ip>:3128` for each
  machine the host reports up, and closed when it goes down. `hearth-host`
  tells it, over a unix socket (`/run/hearth/egress.sock`, one JSON line per
  event) — 40 lines in the host with `std::os::unix::net`, no new dependency.
  On start, `hearth-egress` runs `ip -j addr show` once and binds what already
  exists, so a restart does not need every machine to bounce.
- **Request handling.** `CONNECT host:443` opens a bidirectional copy after
  the checks; `GET http://host/…` forwards the request line as written, so the
  log has the path for plain HTTP. Anything else — other methods over 80 are
  fine, other ports are not — is refused with a one-line body naming the host
  and the config file.
- **Guard (E-5).** Before connecting: refuse an IP literal unless it is listed
  verbatim; resolve with the system resolver; refuse if *any* returned address
  is in `127/8`, `169.254/16`, `10/8`, `172.16/12`, `192.168/16`, `::1`,
  `fc00::/7`, `fe80::/10`; connect to the address that was checked.
- **Log line**, one per request, flushed per line:

  ```json
  {"at":"2026-11-02T21:04:11.882Z","slot":7,"method":"CONNECT",
   "host":"github.com","port":443,"status":200,"up":812,"down":42118,
   "ms":412}
  ```

  `machine` and `person` are filled by the control plane at ingest from the
  slot, so a host-side file never needs database knowledge. Rotation: one file
  per UTC day under `state_dir`, seven kept, pruned at start and again on the
  first line of each new day. The ingest cursor (PR 2) is what will let a file
  be removed only once it has been read; until then a host that runs for more
  than seven days without ingest loses the oldest rows.
- **Tests.** Unit: allowlist match (exact, subdomain, trailing dot, case,
  IDN refusal, wildcard), guard ranges, request parsing, limits. Integration on
  loopback with a local echo server: tunnel bytes both ways, refusal bodies,
  log completeness. **Red proofs**, each caught: `egress-allowlist-substring`,
  `egress-ssrf-private-range`, `egress-ssrf-dns-pin`, `egress-port-443-only`,
  `egress-log-every-tunnel`.

### As built: the draft, 2026-11-02

`crates/hearth-egress` exists with the proxy, the allowlist, the guard, the
limits and the log. What ran, and what did not:

- 39 unit tests pass. Two more are `#[ignore]`d because they bind a loopback
  socket and this build sandbox refuses `bind` (`Operation not permitted`); run
  them with `cargo test -p hearth-egress -- --ignored` on a host.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` are
  clean.
- Not built in the workspace: the sandbox cannot write `Cargo.lock` or
  `target/`, so the crate was compiled and tested from an isolated copy of the
  same sources. The first `cargo build -p hearth-egress` in `fcnest` adds it to
  `Cargo.lock`.
- Not run at all: a real tunnel to a real host, the nftables rules, the guest
  image, and the control-plane ingest — those are PR 2, and the acceptance list
  below stays unclaimed until then.

**After an independent security review** (static only; it could not build
either), these changed, all now covered by tests:

- A connection is bounded before its head is read (`max_tunnels × 4` per
  listener), and a transient `accept` failure (`EMFILE`, `ENFILE`, `ENOBUFS`,
  `ECONNABORTED`) pauses and continues. Previously one guest could exhaust
  descriptors, and one such error returned `Err`, which ended the process —
  taking egress from every machine on the host.
- The header deadline now covers the whole block, not each read, so a slow
  drip cannot hold a socket for hours.
- A relay half-closes the far side on EOF and ends after five minutes without
  moving a byte. Before, a close-delimited response and a client that kept its
  socket open both hung forever, holding a permit and writing no row.
- The byte budget is charged as bytes move, so concurrent tunnels cannot
  multiply it by `max_tunnels`.
- An I/O error after the decision keeps the request's method, host and port in
  the log instead of erasing them to `invalid`; a client could otherwise
  suppress its own attribution with an RST.
- Logged hosts are cut to 255 bytes, the state directory is `0700`, and pruning
  also runs on the first line of a new day (it used to run only at start, so a
  long-running unit kept every file forever).
- A listener outside `172.30.0.0/16` or on slot 0 is refused at load instead
  of being logged as slot 0; `main` fails rather than guessing.
- The guard also refuses `198.18/15`, `192.0.0/24`, `192.88.99/24`, `240/4`,
  NAT64 `64:ff9b::/96`, 6to4 `2002::/16` and IPv4-compatible `::a.b.c.d`.
- A bare LF or CR in a head is refused, so the `Connection: close` rewrite
  cannot be bypassed by an origin that accepts bare LF; `@` in a path is no
  longer mistaken for userinfo.

Subsequent draft work added independent retries for unavailable listener
addresses, a peer check against the slot's guest address, and source- and
destination-scoped rule generation for the proxy and both DNS transports.
The host rules are disabled by default and not wired into startup; the DNS
forwarder, listener lifecycle, ingest, and host acceptance remain open. The
control plane's ingest cursor must exist before pruning claims to wait for it.

### As built: PR 1, 2026-11-03

Branch `feat/egress-proxy`, on top of the draft above. Decisions made on the
way are in the [egress decision log](../decisions/guest-egress.md).

- **The tunnel limit is enforced.** The draft created the per-machine
  semaphore, but only tests acquired it, so E-10's 64 tunnels was not a limit.
  A request now takes a tunnel after the port and budget checks and before the
  lookup, and holds it until the exchange ends. A refusal answers 503 and logs
  `denied: "tunnels"`.
- **Header bytes are charged.** A plain request's forwarded head and the
  origin's response head, and any CONNECT bytes that arrived with the head,
  now count against the per-minute budget. Before, a stream of small requests
  moved bytes the budget never saw.
- **What PR 1 refuses**, each with a logged reason: a port other than 443 for
  `CONNECT` or 80 for an absolute URI (`port`); a name not on the list
  (`allowlist`); an IP literal not listed verbatim (`allowlist`); any answer
  or literal in a private or special range (`private_range`); a name that
  does not resolve (`unresolvable`); a spent minute (`bytes`); every tunnel in
  use (`tunnels`); too many unread connections (`busy`); a head that cannot be
  read or has a bare CR or LF (`malformed`). Raw TCP, UDP, SSH and SMTP never
  reach the proxy at all: there is no route for them.
- **Red proofs**, all seven caught by `scripts/gate-egress.sh`:
  `egress-allowlist-substring`, `egress-ssrf-private-range`,
  `egress-ssrf-mixed-answer`, `egress-port-443-only`,
  `egress-log-every-tunnel`, `egress-tunnel-limit`,
  `egress-head-bytes-charged`. `egress-ssrf-dns-pin`, listed above, became
  `egress-ssrf-mixed-answer`; the decision log says why.
- **Checks run** on macOS with a plain cargo (`HEARTH_EGRESS_CARGO`, outside
  `$HOME`, private `CARGO_HOME`): `cargo fmt --check`, `cargo clippy
  --all-targets -D warnings`, and 48 tests with the loopback ones included
  (46 in the library, 2 in the binary). Not run: anything on Linux, a real
  tunnel to the internet, the host rules, the guest, ingest. Those are PR 2,
  and the acceptance list below is still unclaimed.

## PR 1b — the DNS forwarder

- **Two real listeners, one per slot**: UDP on `<host_ip>:53` and TCP on
  `<host_ip>:53`. Both forward to the host's configured resolver, share the
  limits and the log, and are required: a UDP-only stub loses every answer
  that sets `TC` and expects the client to retry over TCP, and some resolvers
  use TCP first.
  Log line: `{"kind":"dns","slot":7,"transport":"udp","name":"registry.npmjs.org","status":0}`.
- Dependency: `hickory-proto` for wire parsing. Rejected alternative: no DNS
  forwarder, because `apt` and `nix` resolve names themselves, which makes the
  recipes — the whole point of this PR — fail in a way that looks like a
  network outage.
- Red proofs: `egress-dns-logged`, `egress-dns-limit`, and
  `egress-dns-tcp-answer` (a truncated UDP answer is retried over TCP and
  succeeds).

### As built: PR 1b, 2026-11-03

Branch `feat/egress-dns`, stacked on PR 1. Decisions are in the
[decision log](../decisions/guest-egress.md).

- `src/dns.rs`: one UDP and one TCP listener per machine on its host-side
  address, port 53. Queries are forwarded unchanged to the host's upstream:
  `resolver` in the config, or else the first `nameserver` in
  `/etc/resolv.conf`, read once at start. A query that came over TCP is
  forwarded over TCP, so a truncated UDP answer can be retried whole.
- **The parser is hand-written, not `hickory-proto`.** It reads the header,
  checks it is a standard query, and reads the first question's name. A
  compression pointer, a label over 63 bytes or a name over 255 is refused.
  Unit tests and two property tests cover it.
- **One budget per machine**, shared by its proxy and its resolver.
  `dns_per_minute` (default 1000) counts UDP and TCP together, malformed
  packets included. A query over it is answered `REFUSED` and never reaches
  upstream. A flood writes one log line a minute, not one per packet.
- **Log line**, in the same file as the proxy's:
  `{"at":"…","kind":"dns","slot":7,"transport":"udp","name":"registry.npmjs.org","status":0,"ms":3}`.
  `status` is the response code. `denied` is `dns_rate`, `malformed` (no
  reply is sent) or `upstream` (answered `SERVFAIL`).
- **Red proofs**, all caught by the gate: `egress-dns-logged`,
  `egress-dns-limit`, `egress-dns-tcp-answer`.
- **Checks run** on macOS with a plain cargo, as for PR 1: format, clippy
  `-D warnings`, 61 tests with the loopback ones included (59 library, 2
  binary), run five times without a failure, and all ten egress red proofs.
  Not run: binding port 53 on a real host address (it needs root, and an
  address only a Linux host with a machine has), a real upstream, the host
  rules or the guest's resolver.

## PR 2 — the host, the guest image, and the console

**`hearth-host`**

- When egress is enabled, `install_tap_filter` accepts only traffic arriving
  on this slot's TAP from its guest IP to its host IP: TCP port 3128, UDP port
  53, and TCP port 53 for DNS fallback. Each accept must name both IPs and the
  TAP; never accept the subnet. The forward chain is unchanged.
- `tap_up` sends `{"up":<slot>}` to `/run/hearth/egress.sock` after the link is
  up; `tap_down` sends `{"down":<slot>}` before deleting the table. If the
  socket is absent, the event is a no-op and the machine simply has no proxy.
- One new rpc op, `("egress","log")` with `--from <byte offset>`, returning at
  most 64 KiB of JSONL and the next offset. `hearth-host` reads only its own
  `state_dir`, never a path from the request.

**Guest image** (`images/nixos/guest.nix`)

- `hearth-net` also sets `ip route replace default via <host>` and writes
  `/etc/resolv.conf` with `nameserver <host>`.
- Proxy configuration, so nothing in the guest has to know: `http_proxy`,
  `https_proxy`, `no_proxy=localhost,127.0.0.1` in `/etc/environment` and
  `DefaultEnvironment`; the Chromium policy file; `/etc/{cargo,pip,npm}` config.
- The image changes are inert until the host has an egress config: with no
  proxy listener, connections fail fast, exactly like any other unreachable
  address. Keep the route in the image — a guest without a default route
  cannot even try.

**Control plane**

- Migration, **number chosen only after `schema_migrations` is reconciled**
  (see Coordination above): `egress_requests(id, host_id, machine_id,
  person_id, at, method, host, port, status, bytes_up, bytes_down, ms,
  denied_reason, file_identity, byte_offset)`, append-only, indexed by machine
  and time, with `UNIQUE (host_id, file_identity, byte_offset)`.
- **Cursor row per host**, not per process:
  `egress_log_cursors(host_id, file_name, file_identity, offset, advanced_at)`.
  `file_identity` is the SHA-256 of the file's first 4 KiB (portable across a
  copy or a re-created file, unlike an inode). A file that reappears with a
  different identity resets that host's cursor; the unique key drops the rows
  already ingested from the old file.
- **One transaction per tick**: the inserts and the cursor advance commit
  together, so a crash either loses the tick (re-read, deduplicated by the
  unique key) or applies it entirely. The insert is
  `ON CONFLICT (host_id, file_identity, byte_offset) DO NOTHING`.
- An ingest step beside the existing per-minute usage sample
  (`service/usage.rs::sample_usage`), bounded per tick; a partial line at the
  current offset is left for the next tick rather than parsed.
- Console: "Recent outbound" on the machine card, filtered to denials by
  default; a denial inserts a `papercut` naming the host and the config file.
  The thread view links to the machine's list rather than inventing a
  per-thread row (E-7).
- **The journal gets a denial, not a request.** A `deny` is an event worth
  interrupting a person for; a successful `cargo fetch` is not.

### As built: PR 2a, 2026-11-03

PR 2 is split in three so each part can be reviewed and verified on its
own. 2a (branch `feat/egress-host`, stacked on 1b) wires the host. 2b is
the guest: route, resolver and proxy settings. 2c is the log: the `egress
log` RPC, ingest into `egress_requests`, the denial journal event and the
console.

- **hearth-host** (`host/network.rs`): when `/etc/hearth/egress.toml`
  exists, each TAP's table accepts exactly three new flows, from its guest
  address to its own host address on its own TAP: TCP 3128, UDP 53, TCP 53.
  Forwarding is still dropped both ways. The rule shape is the Hearth Codex
  session's draft. After a TAP is up it writes `{"up":N}` to
  `/run/hearth/egress.sock`; before a TAP goes it writes `{"down":N}`. A
  missing socket or a stopped unit never fails a start or a stop.
- **hearth-egress**: listeners follow those events. The config's static
  `listeners` is gone; `proxy_port` (default 3128) and `events` replace it.
  At start the unit reads `ip -j -4 addr show`, so a restart reopens every
  running machine's listeners without restarting the machine. One failed
  listener costs that machine that service; it no longer ends the process.
- **deploy/nixos**: `services.hearth.host.egress.{enable,allow,resolver}`
  writes the config (mode 0600) and a `hearth-egress` unit: root, with only
  `CAP_NET_BIND_SERVICE` in its bounding set, `ProtectSystem=strict`, and
  `ConditionPathExists` on the config. Three new eval checks.
- **Red proofs**, 14 in all, caught: `egress-tap-rule-names-guest-and-host`,
  `egress-tap-rules-only-when-opted-in`, `egress-host-tells-slot-up` and
  `egress-events-refuse-bad-slots` are new.
- **Checks run** on macOS: format, clippy `-D warnings` on both crates,
  hearth-egress's tests, hearth-host's network tests (10, with the fake
  `Sys`), `nix eval` of deploy/nixos's 25 checks for aarch64 and x86_64,
  and the 14 red proofs. The whole hearth-host suite has two failures,
  `vsock` tests about socket path length, and they fail the same way
  without this change (macOS allows a shorter socket path than Linux).
  **Not run:** a real nftables load, a real TAP, the unit on a NixOS host,
  a guest using any of it. The acceptance list below needs 2b and 2c and a
  Linux KVM host.

### As built: PR 2b, 2026-11-03

Branch `feat/egress-guest`, stacked on 2a.

- **hearth-host:** with egress on, the Firecracker boot arguments end in
  `hearth.egress=1` (`firecracker::GuestEgress`, both the direct and the
  jailed launch). Without it they are exactly as before.
- **Login dispatcher** (`host/accounts.rs`): before `env -i`, it reads
  `/run/hearth/egress.env` and passes `http_proxy`, `https_proxy`, their
  upper-case forms and `no_proxy=localhost,127.0.0.1`, only for a regular
  file whose first line is a machine proxy address. A real Bash runs the
  snippet in `tests/egress_env.rs` against good, hostile, missing and
  linked files.
- **Guest image** (`images/nixos/guest.nix`, `hearth-net`): on the flag, it
  adds the default route via the host end of the `/30`, registers that
  address with `resolvconf`, writes the proxy file, and sets the variables
  for later services. Login shells read the file in
  `environment.extraInit`. Without the flag nothing changes.
- **Red proofs**, 17 in all, caught: `egress-boot-flag-only-when-opted-in`,
  `egress-dispatcher-checks-proxy-address` and
  `egress-dispatcher-refuses-links` are new. The image's eval checks (5)
  run in the gate; one was shown to fail with the flag's `exit 0` removed.
- **Checks run** on macOS: format; clippy on both crates; the hearth-host
  suites this touches (egress_env 4, network_isolation 10, net_and_config
  7, accounts 28, jailed_launch 13, lifecycle 20); the whole hearth-host
  suite apart from the two known macOS `vsock` path-length failures; `nix
  eval` of both flakes for aarch64 and x86_64. The snippet ran under macOS
  Bash 3.2; the guest has Bash 5. **Not run:** booting the image, a real
  route or resolver, a tool fetching through the proxy.
- **Not done here:** the Chromium policy and per-tool config files the spec
  lists. `curl`, `git`, `cargo`, `pip`, `npm` and nix read these
  environment variables, so they should need no file of their own. That is
  not yet verified in a guest; the acceptance run will show it. Chromium
  needs its policy when the browser item (agent reach 3) lands.


### As built: PR 2c, 2026-11-03

Branch `feat/egress-ingest`, stacked on 2b. Decisions are in the
[decision log](../decisions/guest-egress.md).

- **hearth-host:** `{"op":"egress_log","file":…,"from":…}` returns complete
  lines with their exact byte offsets from one day file, at most 64 KiB, the
  next offset, the next day's file once this one is finished, and each slot's
  machine name. The named file is only ever matched against the directory's
  listing. A host without the config answers `{"enabled":false}`.
- **Migration 0089:** `egress_requests` (append-only; ids as plain values, as
  in `audit_events`) and `egress_log_cursors`. No index beyond the unique key
  until a measured query needs one.
- **Ingest** (`service/egress.rs`): beside the usage sample, up to 32 reads per
  host per tick. Each read's rows, cursor and events are one transaction. A
  re-read inserts nothing and repeats no event. A line that is not a row is
  skipped; text is bounded and cleaned first, so no line can stop a host's log.
- **Denials:** `allowlist`, `port`, `private_range`, `bytes`, `tunnels` and
  `dns_rate` become `egress.denied` audit rows, one per machine, name and
  reason per read, 32 at most and one more saying how many were dropped.
  `allowlist` also becomes a papercut naming `/etc/hearth/egress.toml`.
- **Console:** "Recent outbound" on the machine page, from `GET
  …/machines/{machine}/egress`: refusals by default, everything when asked,
  nothing at all on a machine with no rows.
- **Not in this PR:** turning a denial into an approval request. Approving has
  to change what the proxy allows, so it needs a live allowlist and the
  revocation rules; that is PR 2d.
- **Red proofs**, 25 in all, caught; eight are new. **Checks run** on macOS with
  a private PostgreSQL 16: the egress and host suites, the control plane's
  `egress_ingest` (13), `egress_api` (1), `machine_usage`, `host_overview`,
  `runtime_role` and `migrations`, the console's typecheck and outbound tests.
  **Not run:** the whole control-plane suite, a real host's log over SSH, a
  guest generating any of it. The acceptance list below still needs a Linux
  KVM host.

### As built: PR 2d, 2026-11-03

Branch `feat/egress-approvals`, stacked on 2c. This is E-11's "a denial a team
member can propose from, with a one-click approve for the operator".

- **Asking:** someone who may view a machine can ask for a name that machine was
  actually refused, from "Recent outbound". One open question per name per host.
- **Deciding:** only an instance admin (`Action::ManageEgress`), on the Hosts
  page. A team owner cannot. Allowing applies to every machine on that host.
  Exact names only: no wildcard, no address.
- **Postgres is the truth.** `egress_allowed_names` (migration 0090) says what a
  host allows on top of its config. hearth-host writes a copy,
  `approved-names.json` in the state directory, through `{"op":"egress_allow"}`.
  Each log read reports that copy's digest, and the control plane sends the list
  again when it differs, so a host that was down catches up within a tick. The
  console says when a host does not have a decision yet.
- **What changes when, on the host:**

  | Change | New requests | Open tunnels | Guest DNS |
  |---|---|---|---|
  | A name is allowed | Allowed from the next request | Not affected | Never gated |
  | A name is removed | Refused from the next request | Closed at once; the row logs `revoked` with its byte counts | Answers already cached do not help: no packet leaves except through the proxy |
  | The approved file is damaged | Last good list stays | Not affected | Not affected |
  | `egress.toml` changes | Needs a unit restart, as before | Closed by the restart | Not affected |

  hearth-egress re-reads the file on `{"reload":true}` and every 30 seconds, which
  bounds how long a removal can wait once the host has it. The worst case is the
  host being unreachable: the removal then waits for the host, and the console
  says so.
- **Red proofs**, 33 in all, caught; eight are new.
- **Checks run** on macOS: the gate (see the PR). `removing_a_name…` drives a real
  tunnel through the proxy to a loopback origin; the test build alone may connect
  past the guard to reach one. **Not run:** the whole control-plane suite (too
  large for this disk), a real host, a guest.

### As built: review fixes, 2026-11-03

Branch `feat/egress-review-fixes`, stacked on 2d. Reviewing #6-#11 found ten
problems the gate could not see. Where this section differs from text above, this
is what the code does.

- **The firewall.** An accept in Hearth's table does not stop a later chain, and a
  NixOS host's input chain runs later with a default of drop. The module now opens
  TCP 53 and 3128 and UDP 53 on `hth*`, for both firewall backends. Hearth's table
  still decides which traffic gets that far.
- **Fixed settings.** `state_dir`, `proxy_port` and `events` are gone from
  `egress.toml`; setting one is an error. The file holds `allow`, `resolver` and
  the limits. The log is always in `/var/lib/hearth-egress`.
- **Provider sessions** read the same proxy file as the login dispatcher.
- **Attribution.** A line older than the machine now on its slot is stored with no
  machine, team or person. This assumes the host's and control plane's clocks
  agree to within the time a machine takes to boot.
- **Names** are stored as the allowlist compares them: lower case, no trailing dot.
- **A machine's list** shows where only the names it was refused stand.
- **The reader** moves past a partial last line once a newer day exists, and past
  a line longer than a chunk.
- **Approved names** are sent once per tick, apart from the log.
- **Retention.** `egress_requests` keeps requests 30 days and DNS lookups 7, in
  batches of 5000 per kind per tick. This replaces "append-only" in PR 2c: rows can
  expire but cannot be rewritten.


## Acceptance

Run on a Linux host with KVM and a real machine: `scripts/smoke-egress.sh`, as a
user with sudo, on a test host. `--preflight` checks prerequisites and changes
nothing. `--installed-unit` uses a NixOS host's own unit and config, and is the only
mode that exercises the module's firewall rules. It reports `SKIP`, never a pass, for
what it cannot show: a tool the image lacks, the filter being installed before the
link is up, provider sessions, and how the console draws the list. The current
NixOS image has no `cargo`, `npm`, `pip` or `apt-get`, and Ubuntu guests get no
proxy, so those stay unproved until an image has them.

- `curl -s https://crates.io` in the guest returns 200; `curl -s
  https://example.com` returns 403 with the refusal text.
- `cargo fetch`, `npm ci`, `pip download`, `apt-get update` and `git clone
  https://github.com/…` succeed.
- `curl --noproxy '' -x <proxy> http://169.254.169.254/` and
  `curl --noproxy '' -x <proxy> http://127.0.0.1/` are refused by the guard,
  with two log rows naming the reason. `--noproxy ''` is necessary because the
  guest's `no_proxy` setting otherwise bypasses the proxy for loopback.
- From another machine's guest, this machine's `172.30.x.1:3128` is
  unreachable, and its own is reachable only from its own TAP.
- `sysctl net.ipv4.ip_forward` is `0` before, during and after; `nft list
  ruleset` shows the filter installed while the link is down.
- Every request above has exactly one `egress_requests` row, with the right
  host and status, and the machine card shows them.
- Stop the `hearth-egress` unit: the machine still has its route, gets
  connection refused, and the console says nothing new. Start it: immediate
  recovery, no machine restart.
- A host without `/etc/hearth/egress.toml` boots and runs a machine exactly as
  today, with no listener and no extra nft rule.

## Not in this PR

Ports other than 80/443; SSH or SMTP egress; per-thread attribution; TLS
inspection; per-team allowlists; quota-based throttling by person; a GUI for
the allowlist; and permanent public hosting (the next PR, which turns a
temporary `expose_port` into a stored route with a name and a certificate).
