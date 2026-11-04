# Guest egress: decision log

Append-only, newest last. The design decisions E-1 to E-12 are in the
[spec](../plans/guest-egress.md#decisions); this log records what changed or
was decided while building it, with the evidence. Correct an entry with a new
one rather than editing it.

## 2026-11-03 — Slice 1 runs on Hearth's own host

The owner decided slice 0: keep Hearth's Firecracker host and egress design,
and borrow specific pieces of Vibemon rather than adopting it as the VM layer
(`docs/decisions/vibemon.md`). Two pieces land in egress. Vibemon's
private-range test addresses (`100.64.0.1`, `::ffff:10.0.0.1`,
`169.254.169.254` and the rest) were already in `guard.rs` when PR 1 started.
Defining what a live allowlist change does to open tunnels and cached DNS
answers belongs to PR 2, where the reload happens.

## 2026-11-03 — A tunnel is counted from the decision, not from the connect

E-10 set 64 concurrent tunnels per machine. The draft created that semaphore,
but only tests acquired it (`limits.rs` `try_tunnel`). A request now takes a
tunnel after the port and byte checks and before the DNS lookup, and holds it
until the exchange ends. A request waiting on a slow resolver is holding
resources and counts. A refusal answers 503 and logs `tunnels`, a separate
word from `busy`, which refuses a connection before its head is read.
Proof: `egress-tunnel-limit`.

## 2026-11-03 — Header bytes count against the byte budget

E-10's 200 MiB/min was charged only inside the relay. The plain request's
forwarded head, the origin's response head and CONNECT bytes that arrived
with the head were not charged. They cross the uplink, so they now count. The
plain-head exchange moved into `exchange_heads` so it can be tested on
loopback without the guard. Proof: `egress-head-bytes-charged`.

## 2026-11-03 — `egress-ssrf-dns-pin` became `egress-ssrf-mixed-answer`

The spec listed a red proof named `egress-ssrf-dns-pin`. The pin itself is
structural: `Guard::target` returns a `SocketAddr` taken from the answer it
checked, and the proxy's only outbound connect, `TcpStream::connect(address)`
in `exchange`, takes that value. No call in the crate connects by host name,
so there is no second lookup for a test to catch. A test that could catch one
would need a fake resolver and a connector seam the crate does not have.
The defect that tests can catch is checking only part of the answer, so the
proof removes the "any address" check (`any_private_address_in_the_answer_refuses_the_name`).
Review the pin by reading: any new `connect` taking a host string reopens
the bypass.

## 2026-11-03 — The egress checks may run cargo outside the Lima VM

`tests/mutations/README.md` says Rust checks go through `scripts/lima-dev.sh`,
never cargo on the Mac. The egress checks and `scripts/gate-egress.sh` keep
that as the default. `HEARTH_EGRESS_CARGO` names another cargo instead:
`hearth-egress` has no Linux-only dependency, and `fcnest` was a fresh VM
without a toolchain on 2026-11-03. The macOS run used a worktree outside
`$HOME` with a private `CARGO_HOME`, so the shared `ra-jit` wrapper never saw
it. Host-wiring checks (PR 2) need Linux and stay on the VM.

## 2026-11-03 — Loopback tests stay ignored by default; the gate runs them

Six proxy tests bind `127.0.0.1` and are `#[ignore]`d because the sandbox the
draft was written in refused `bind`. They pass on a normal host. The gate and
every red proof run with `--include-ignored`, so ignoring them never hides a
failure there.

## 2026-11-03 — The DNS parser is hand-written; no `hickory-proto`

PR 1b's spec named `hickory-proto` for wire parsing. The forwarder sends
every packet on unchanged and needs only the id, the QR, opcode, TC and
RCODE bits, and the first question's name: about seventy lines with the reply builder. It
refuses compression pointers, labels over 63 bytes and names over 255.
`hickory-proto` was not in the local registry, and it would have brought a
dependency tree into a process that runs as root. The parser has unit tests
for each refusal and property tests: arbitrary bytes never panic, and a
query built from labels parses back to the same name and id. Revisit if the
forwarder ever has to read answers' records.

## 2026-11-03 — DNS shares the machine's budget; a flood logs once a minute

The proxy and the resolver of one machine hold the same `Limits`.
`dns_per_minute` counts every packet, malformed or not, over both
transports. A query over it is answered `REFUSED` without reaching upstream.
Only the first refusal of each minute is logged, so a guest cannot turn a
packet flood into one disk write per packet. The rows written per minute
are bounded by `dns_per_minute + 1`.

## 2026-11-03 — The resolver is the host's, unless the operator names one

`resolver` in `egress.toml` names the upstream explicitly. Without it, the
first `nameserver` in the host's `/etc/resolv.conf` is used, read once at
start. A machine's own address (`172.30.0.0/16`) or the unspecified
address is refused as the resolver.

## 2026-11-03 — DNS remains a channel out, by design (E-8)

A guest can encode data in the names it looks up, and the host's resolver
will carry those lookups to whoever serves the domain. E-8 accepts this: the
allowlist is the proxy's, and every name is logged, so the channel is
visible. It is also rate-limited. Closing it would mean answering only
allowlisted names. That is a separate decision, because `apt`, `nix` and
language toolchains look up names the allowlist covers only by suffix.

## 2026-11-03 — PR 2 is three PRs: host, guest, log

The spec's PR 2 covers the host, the guest image and the control plane at
once. Split so each part can be checked on its own. 2a wires hearth-host
and hearth-egress and adds the NixOS unit. 2b configures the guest. 2c adds
the `egress log` RPC with its consumer, the ingest, so neither lands
unused.

## 2026-11-03 — Listeners follow hearth-host's events; the static list is gone

PR 1's config listed listener addresses. hearth-host owns the TAPs, so it
now says when a slot is up or down, on a root-only unix socket, as the spec
planned. A static list would have had the operator enumerate slots, and
would have held sockets on addresses that come and go. At start the unit
reads the host's addresses once, so a restart needs no machine to bounce. A
slot's bind is retried for up to 30 seconds, then given up on. Before, a
listener failure ended the process and took every machine's egress with it;
now it costs one machine one service.

## 2026-11-03 — Agent commands get no environment from the image

hearth-host's login dispatcher runs agent commands under `env -i` with a
fixed `HOME`, `USER`, `LOGNAME`, `SHELL` and `PATH`
(`crates/hearth-host/src/host/accounts.rs`, `login_dispatcher`). Proxy
variables set in the guest image, such as `networking.proxy` or
`/etc/environment`, would therefore reach human shells but not the agent.
2b has to put `http_proxy`, `https_proxy` and `no_proxy` into the dispatcher
itself when egress is on.

## 2026-11-03 — The NixOS egress config is written as text

`pkgs.formats.toml` builds the file, so `nix eval` alone could not inspect
it, and the module's checks are evaluation-only. The module writes the TOML
as text: JSON strings and arrays of strings are valid TOML values. A
hearth-egress test parses exactly that shape.

## 2026-11-03 — The guest learns about egress from its kernel command line

The guest needs to know two things: whether the host proxies it, and the
proxy's address. The address is the host end of its own `/30`, which the
guest already derives from its MAC. Whether egress is on, it cannot derive.
If the guest always set a route and proxy, a host without egress would drop
its SYNs, and every tool would hang until its connect timeout instead of
failing at once as it does today. hearth-host therefore appends
`hearth.egress=1` to the Firecracker boot arguments, only when its egress
config exists. The NixOS image's `hearth-net` acts only on that flag. The
alternative was to pass the flag through the account-writing filesystem
worker, which changes that worker's protocol for one bit.

## 2026-11-03 — Agent commands get the proxy from a root-written file, checked

When the flag is set, `hearth-net` (root, at boot) writes
`http://<host>:3128` to `/run/hearth/egress.env`. The login dispatcher reads
that file's first line before its `env -i` and passes the six proxy
variables only if the line is exactly `http://172.30.<n>.<n>:3128` and the
file is a regular file, not a link. Anything else passes nothing. The
dispatcher text is the same for every guest, and nothing about a machine is
baked into it. A guest's root could point its own agents at another
address, but it can already do anything to its own guest, and the host's
TAP rules still allow only that guest's proxy and DNS. `no_proxy` stays
`localhost,127.0.0.1` (E-12). Login shells read the same file through
`environment.extraInit`, and services started after boot, such as
nix-daemon, get the variables from `systemctl set-environment`. Ubuntu
guests run no `hearth-net`, so they get none of this until their image has
an equivalent; the dispatcher simply finds no file.

## 2026-11-03 — Migration 0089, after reading the real histories

The spec held the number until `schema_migrations` was reconciled. The live
database (`hearth_live`) has 78 migrations, highest 78, so nothing above 78 is
applied anywhere that can be read: `fcnest` is stopped and `hearthtest` did not
list. Claims on branches and checkouts run to 0088: #4 and #5 hold 0079-0086,
the self-improvement branch 0087-0088, the script-recovery worktree 0079-0083
under other names, and the shared checkout `0085_model_first_delta`. 0089
collides with none. The runner allows gaps and applies any unapplied version
in list order, so the gap costs nothing. Whoever lands those keeps their
numbers; this one does not move.

## 2026-11-03 — File identity is the first line, not the first 4 KiB

The spec identified a log file by the SHA-256 of its first 4 KiB. A file under
4 KiB changes that hash with every line, and the unique key includes the
identity, so every young file would have been ingested repeatedly. The first
complete line never changes once written and differs between a file and its
recreation (it carries a millisecond timestamp), so it does the same job.
A line written to yesterday's file after the reader has moved on, in the
milliseconds around midnight, is not read. That is accepted.

## 2026-11-03 — Denials go to the audit chain, not a thread's journal

E-7 says a proxy cannot see a thread, and `thread_events` is per thread, so "the
journal gets a denial" cannot mean a thread's journal. The tamper-evident record
that is not per thread is `audit_events`. Each read records one row per
(machine, name, reason), with a count, 32 at most. A guest chooses the names it
asks for, and audit rows take the chain's global lock, so an uncapped row per
refusal would let one guest slow every audit write on the instance. The table
keeps every line regardless. Only refusals of policy are events: `busy`,
`upstream`, `unresolvable` and `malformed` are shortages or failures and stay
rows.

## 2026-11-03 — No index on egress_requests beyond the unique key

The spec asked for an index by machine and time. The owner's rule is indexes
only when a measured query is slow. The list scans until then. It is the first
thing to measure once a real host is producing rows; the table also has no
retention yet.

## 2026-11-03 — Approval of a refused name is PR 2d

The owner's plan has a denial able to become an approval request. In this PR it
becomes a papercut naming the config file, and an operator edits that file. An
approval that changes nothing would be false, so a real one has to change what
the proxy allows: a live allowlist on the host, plus what a removal does to open
tunnels and cached answers. Those belong together.

## 2026-11-03 — A removed name closes its open tunnels

A removal that left connections open would not be a removal: a long-lived tunnel
could outlast the decision indefinitely. So a tunnel ends as soon as its name
leaves the list, and the row keeps its bytes and logs `revoked`. This is the
semantic the Vibemon review asked the spec to define. The operator's own
`egress.toml` is not live: it changes on a unit restart, which also closes
tunnels. `revoked` is not an audit event, because the removal itself is one.

## 2026-11-03 — The operator's config and approved names stay apart

Approved names live in their own file and only add to `egress.toml`, which NixOS
owns and the control plane must never write. That file is exact names only and
is refused whole if anything else is in it: a wildcard or address there would
widen policy past what someone looked at. A bad file keeps the last good list,
at start falling back to the config alone. The file is checked in three places
(control plane, hearth-host, hearth-egress) because each is a boundary: hearth-
egress cannot assume who wrote it.

## 2026-11-03 — Only a refused name can be asked for

A team member can ask, but only about a name their machine was refused with
reason `allowlist`. A guest can already choose what it gets refused, so this
does not stop a determined one; it does keep the operator's list to things that
happened, with no free-text field, and one open question per name per host
bounds it.

## 2026-11-03 — An approval is per host

The owner's plan and E-11 make the allowlist operator-only, and the proxy holds
one list per host. So allowing a name applies to every machine on that host,
whoever asked, and the operator's page says so. Per-machine lists within an
operator's cap remain later work (E-11).

## 2026-11-03 — What the review of #6-#11 changed

A review of the stack found ten problems. All 33 red proofs and every other gate
step passed with all of them present: a proof shows a test catches the defect it
was written for, not that the design is whole. Each fix now has its own proof.

## 2026-11-03 — Settings that other parts hardcode are not settings

`proxy_port`, `state_dir` and `events` could be set in `egress.toml`, but the host's
firewall rule, the guest's proxy file, the dispatcher's check and hearth-host's log
reader all name the same values. Changing one failed silently, in the worst case
reporting an approval as applied when the proxy never saw it. hearth-host has no
TOML parser and should not gain one for this. They are constants, and a config
naming one is refused.

## 2026-11-03 — A line older than its slot's machine has no owner

Slots are reused as soon as a machine is deleted, and a log can be read long after
it was written. The alternative, carrying the machine's name in each line, needs
hearth-egress to learn names it cannot recover after a restart. Comparing the line's
time to the machine's creation needs nothing new. It trusts host and control plane
clocks to agree within a machine's boot time; a wrong guess in that window can only
lose attribution or, if the old machine was deleted seconds before, credit a few
lines to the new one. Such lines keep their slot and stay out of every team's list.

## 2026-11-03 — egress_requests expires, and gets one index

The table was append-only with no retention: at the query budget one machine writes
1.4 million DNS rows a day, and nothing could ever remove them. Refusals that matter
are permanent in `audit_events`, so this table is an operational record: requests
30 days, lookups 7. `UPDATE` stays refused. Measured on 3 million rows (705 MB) on
the development Mac: finding expired rows took 360 ms without an index on `at` and
0.02 ms with one (64 MB), on every sampler tick, so it has one. The machine's list
took 150-180 ms, and an index on machine and time took `all` to 0.2 ms but left the
refusals query at 210-250 ms. That is not slow enough to pay for yet. Measure again
on a real host.

## 2026-11-03 — One spelling of a name, and the proxy sets `Host`

Reviewing what a proof of the matcher would have to say found that the matcher
and the resolver saw different strings. `*.github.com` permitted
`evil.example#.github.com`, `x..github.com` and `github.com..`, and the proxy
then resolved what the client wrote. None of those reached `evil.example`:
`getaddrinfo` treats the whole string as one name under `github.com`. But the
docs said one trailing dot, and "what was checked is what was looked up" held
only by luck.

- A name now matches only as labels of letters, digits, `-` and `_`, each 1 to
  63 bytes and 253 in all, with one trailing dot ignored. `_` stays because
  real hosts use it.
- `Allowlist::admit` returns the canonical spelling and `Guard::target` resolves
  that.
- A wildcard over a numeric name (`*.1`) is refused at start, because it would
  match IP literals, which the guard documents as listed exactly.
- A plain request's `Host` is replaced with the name from the request line, as
  RFC 9112 section 3.2.2 asks of a proxy. Before, a client could send
  `GET http://allowed/` with `Host: other`, and the origin at the allowed address
  would serve `other`. A folded line goes with the header it continues, so it
  cannot extend the new `Host`.

**What this does not close.** The allowlist decides which address a connection
reaches, not which site on that address answers. A `CONNECT` to an allowed name
can still ask for another site inside TLS (E-2, E-4), and a plain request's body
can still carry a pipelined second request. Whether to change E-2 or E-8 is the
owner's decision and is not made here.

Proofs: `egress-host-labels-only`, `egress-resolves-checked-spelling`,
`egress-wildcard-not-numeric`, `egress-host-overwritten`,
`egress-fold-stays-with-its-header`.

## 2026-11-03 — The forwarder answers only allowlisted names (replaces E-8)

The owner closed the channel the earlier entry "DNS remains a channel out"
accepted. Logging and a rate limit made it visible, but did not bound what left:
1000 names a minute to any domain.

- The forwarder reads the proxy's `SharedAllowlist` for the question's name, so
  a name approved or removed applies to both at once. A name not on it is answered `REFUSED`, logged with `denied: "allowlist"`, counted
  against `dns_per_minute`, and never sent upstream.
- **A query must carry exactly one question and no answer or authority records.**
  Checking only the first question was not enough: the packet is forwarded
  unchanged, so a second question for an unlisted name would have gone with it.
  Anything else is `malformed`, which gets no reply, as before.
- A dot or a backslash inside a label is escaped by the parser, so one label
  `crates.io` is `crates\046io` and the matcher refuses it.
- Answers are not read. A `CNAME` from a listed name may point anywhere; the
  proxy's pin still decides what a connection reaches.
- Every refusal is logged, within the cap, like every answered query. The row
  count stays bounded by `dns_per_minute + 1`, and once-per-name would need state
  that a flood could grow.

No connection is lost. The TAP rules let a guest open only the proxy and DNS, and
the proxy refuses the same names with the same matcher, which agrees with
this check only since names have one spelling (the entry before this one).

**What the operator now carries.**

- The allowlist has to cover lookups as well as connections. A missing name fails
  as `REFUSED` with no text, which a program usually reports as a temporary
  name-resolution failure, not a policy refusal. The row reaches the control
  plane like the proxy's, so an `allowlist` refusal becomes an audit row and a
  papercut naming `/etc/hearth/egress.toml`.
- That papercut also fires for lookups nobody meant to connect to, such as
  reverse lookups. Ingest caps denials per read, so this is noise and not a flood.
- A wildcard is a trust boundary. `*.name` on a domain someone else controls
  reopens the channel to that domain's servers.

**Time sync is not fixed by listing a name.** The guest image runs `timesyncd`
against `*.nixos.pool.ntp.org` (`nix eval` of the guest's config), and the TAP rules
drop UDP 123, so NTP has no route out, with or without this change. Listing those
names would make them resolve and still not sync. Their lookups are now refused,
which shows up as a papercut on each machine that runs it. Turning `timesyncd`
off, and the guest's clock generally, is a separate decision.

**Not closed.** Timing and length channels, data sent to a listed domain, and a
`CONNECT` asking for another site on the same address inside TLS (E-2, E-4). The
additional section and trailing bytes of a query still reach the host's resolver,
but no further than that resolver chooses to pass them.

Proofs: `egress-dns-unlisted-refused`, `egress-dns-listed-name-resolves`,
`egress-dns-refusal-logged`, `egress-dns-one-question`,
`egress-dns-reads-the-live-list`.

## 2026-11-03 — `timesyncd` is off in the NixOS guest

The owner decided what the entry above left open. A guest's TAP accepts the proxy
and DNS and nothing else, so UDP 123 has no route out, by design, and `timesyncd`
could only fail. Since the forwarder started refusing unlisted names, it also
wrote `allowlist` rows that spent `dns_per_minute`. `images/nixos/guest.nix` now
turns it off and clears `networking.timeServers`, and an evaluation check holds both.

**Where the clock comes from.** The VMM, read at boot. On aarch64 that is the
PL031: the first-boot log in `docs/fixtures/slice-3-piece-0/` has
`rtc-pl031 … setting system clock`. That log is from an earlier NixOS boot, not
this branch, and the tree holds no x86_64 boot log, so x86_64 is unverified.

**A machine never resumes.** `hearth-host` has no snapshot load or VM resume. A
checkpoint is a ZFS snapshot, a restore swaps the disk, and every run is a cold
boot that reads the clock again. Stale time after a resume is therefore not a case
Hearth has today. If VM resume is ever added, it has to answer this.

**Checked at boot.** `scripts/smoke-slice1.sh` now asserts that a guest's clock
matches the host's at boot and after stop and start, on both images; on the NixOS
guest, that `timesyncd` is inactive; and on aarch64, that the PL031 line is in the
serial log. This needs root on Linux with KVM and **has not run**.

**Residual.** Drift over a long uptime has not been measured. If it turns out to
matter, the fix is time served by the host, with UDP 123 allowed to the host only,
never internet NTP. The Ubuntu guest image is supplied by the operator and is not
in this tree, so nothing here changes it: if it runs `timesyncd`, its lookups are
refused and show up as papercuts until that image turns it off.

Proof: `egress-guest-no-timesyncd`.

## 2026-11-03 — The acceptance script follows the allowlisted-only forwarder

`scripts/smoke-egress.sh` was written while E-8 stood, and asserted that a refused
name resolves. It now asserts the decision above: a name not on the list fails to
resolve, its lookup is a row naming `allowlist`, an approved name resolves with no
restart, and a removed name stops resolving. Its wait for the proxy's refusal of
`example.com` now names `kind = 'request'`, because the DNS refusal is also a row
and the wait wanted exactly one. It also asserts that `timesyncd` is inactive and that
the guest's clock matches the host's at boot. The PL031 check stays in
`scripts/smoke-slice1.sh`.
