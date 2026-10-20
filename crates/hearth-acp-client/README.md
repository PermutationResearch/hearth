# Hearth ACP v1 client

A bounded, in-process protocol client over owned Tokio `AsyncRead`/`AsyncWrite`
transport halves. It owns no process, identity, filesystem, terminal or policy
executor. Hearth must bind and supervise the guest transport and persist policy
before calling `answer_permission`.

`Client::connect(reader, writer, limits)` returns a clonable `Client`, bounded
`Events` receiver and owned `Connection`. Call `initialize`, then `new_session`
(or negotiated `load_session`), then `prompt`. Consume events concurrently with a
pending prompt; permission requests never block the reader. Call `cancel` to
invalidate all pending decisions and send cancelled outcomes, then `shutdown`
and `Connection::join` to account for transport completion. `join` has a bounded
completion deadline and aborts/joins an unresponsive I/O task. The enclosing guest
supervisor remains responsible for proving process and descendant termination.

One transport binds one session and one active prompt. Outgoing calls and incoming
callbacks validate that binding. Client request IDs and agent permission IDs have
separate directional namespaces. Replies to unknown/completed requests,
duplicate permission IDs, unsupported agent methods, malformed envelopes,
wrong-session traffic, queue overflow and deadline expiry close the connection.
One-call decisions cannot select `allow_always` or `reject_always`. Cancellation
rejects later permission requests and a later successful stop reason.

Bounds cover NDJSON frames, outbound queued bytes, queued commands, client
requests, pending permissions, events, request/permission/write deadlines and
lifetime permission-ID retention (4096). Queue saturation fails closed instead
of waiting behind a blocked prompt. Defaults are intentionally conservative;
operators must set appropriate turn deadlines before deployment.

Only ACP v1 text prompting, updates, permission requests, cancellation and
negotiated session load are supported. Initialization advertises empty client
capabilities: no file or terminal callbacks, external MCP or interactive auth.
Load emits `HistoryUpdate` separately and rejects permission requests during
replay. Load support is a wire feature, not proof of native checkpoint recovery.
Unknown update payloads remain untrusted JSON observations; the journal/policy
consumer must validate its supported event mapping before projecting them.

## Verification, 2026-10-18

Executed on the isolated Linux candidate
`/home/cno.guest/hearth-provider-20261018`, serialized shared target
`/home/cno.guest/hearth-target`:

```sh
CARGO_TARGET_DIR=/home/cno.guest/hearth-target \
  cargo test -p hearth-acp-client --test protocol --release -j1 --offline
```

- Compilable no-transport stub: **7 ran, 6 failed, 1 passed** (exit 101).
- Implemented initial contract: **7 passed**, exit 0.
- Expanded final contract: **13 passed**, exit 0 (no ignored/filtered tests).
- `cargo fmt -p hearth-acp-client` completed; scoped `git diff --check` passed.

Tests cover concurrent text/permission delivery during a prompt; overlapping
numeric IDs in opposite directions; exact pinned fixture exchange; cancellation,
denial and late decisions; wrong-session callbacks; duplicate/unknown replies;
malformed envelopes; oversized unterminated frames; event floods; request and
permission timeouts; and joined shutdown with a stalled peer. Every spawned test
prompt/peer task is joined.

The fixture is a byte-identical copy of
`adapters/acp/qualification/fixtures/acp-v1-write.json`, captured from official ACP
SDK **1.9.0** by the existing qualification harness. SHA-256:
`4b20bfd339aa6bafc58abfb9db4c3b2f1a8ac480a154c912b3a8a1233161ee9a`.
It is a synthetic wire transcript, not a native vendor permission proof.

This crate's tests do not qualify guest identity/process leases, journal
persistence, gateway grants/budgets, native backend enforcement, exact resume,
packaged images or release readiness. No commit/release or Nix build occurred.
