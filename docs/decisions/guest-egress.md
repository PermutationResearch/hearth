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
