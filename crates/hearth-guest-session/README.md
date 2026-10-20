# Hearth guest-session authority and root launcher

The crate contains a signed authority state machine and a Linux root-managed
launcher for explicitly installed qualification artifacts and unique
`hearth-provider-test-*` units. The signed RootService can qualify a root-installed
native bundle; generic native execution admission still returns `Unqualified`.
Linking this crate does not enable a provider or establish production guest readiness.

## Signed authority

`LaunchBinding` fixes team/person/machine/thread/run UUIDs, nonroot UID, login,
epoch, workspace, per-run state directory, artifact digest, policy digest and
managed model route. The model route is independent of a provider's native model
name. Native session IDs never establish authority. Every binding field is
immutable on renewal; a new epoch retains thread scope, requires a new run and
waits for proven cleanup.

Lease version 1 signs this domain followed by canonical typed JSON:

```text
hearth.guest-session.lease.v1\0
```

Encoding is compact UTF-8 JSON with recursively sorted ASCII field names, arrays
in order and typed unsigned integers, without floating point. Lowercase-hex
Ed25519 signatures use strict verification. Binding hashes use the separate
`hearth.guest-session.binding.v1\0` domain. Decoding rejects unknown/duplicate
fields and bounds wire input. This is a versioned typed contract, not a claim of
compatibility with arbitrary JSON canonicalization schemes.

Default leases last at most 60 seconds, with a 300-second hard configuration
ceiling. Future, expired, replayed, wrong-peer, wrong-machine and untrusted
artifact leases are denied. Renewal must precede the currently admitted expiry;
a fresh signature cannot revive an expired active lease. Clock rollback fails
closed. Cancellation and expiry remove execution authority immediately. Only
root-observed empty cgroup, reaped leader and closed unit IPC produce `Stopped`.
Uncertain cleanup blocks replacements. Durable snapshots preserve bounded
per-thread epoch high-water records; restoration never implicitly resumes work.

The synchronous `Supervisor` accepts a trusted observed UID and trusted time.
It does not itself observe processes, kernel peers or files. Its public operations
are admit, renew, authorize, cancel, request_stop, expire, acknowledge_stopped,
snapshot and restore. A caller-created cleanup report is not runtime evidence.

## Linux execution path

The fixed per-person SSH entrypoint is:

```sh
/usr/local/libexec/hearth-guest-launcher relay --socket /run/hearth-provider/control.sock
```

It connects the protected local root-daemon Unix socket. The relay verifies the daemon's root peer credential; the daemon uses
`SO_PEERCRED` to obtain the actual caller UID and compares it with the signed
lease. Socket `ServiceRequest` has no observed-UID field. `AdmissionEnvelope` is
only an internal root-protected systemd credential. The privileged library launch
API must never receive a UID fabricated from untrusted JSON.

The exact canonical state/runtime pair is `/var/lib/hearth-provider` and
`/run/hearth-provider`. Matching single-leaf disposable `hearth-provider-test-*`
pairs under `/var/lib` and `/run` remain supported; nested, empty-suffix, mixed or
unnormalized pairs are refused. Layout validation does not establish filesystem
authority: root configuration and all ancestors must separately be root owned and
free of untrusted write access. It pins launcher, systemd utilities, setpriv and fixed
artifact identities (synthetic executable pins, or whole native manifest plus
a separate wrapper pin). Root state uses an exclusive owner lock and atomic,
fsynced authority snapshots before launch/stop effects. Existing unit/state
identity is refused. Startup reconciles uncertain old units without resuming them.

Workspace traversal opens each component without following symlinks through held
directory descriptors. Root admission records the workspace device/inode in the
protected credential; bootstrap requires its held descriptor to match, and
performs cwd change through `/proc/self/fd/N` while the descriptor remains alive
across exec. The account must match `/etc/passwd`, including UID, primary GID and
private person home. Native state is created under that person's private home.
Production filesystem race/escape qualification remains required.

PID1 creates a system `Type=notify` service before payload execution, with
`NotifyAccess=main`, a finite startup timeout, `RuntimeMaxSec=1s`,
`KillMode=control-group`, bounded stop time, readonly cgroup mounts, private
network/tmp namespaces, restricted proc visibility, no-new-privileges, and
CPU/memory/task limits. After validation, the root bootstrap sends READY plus a
signed-lease-bounded `EXTEND_TIMEOUT_USEC` and a public sequence-only STATUS.
Renewals independently update the bootstrap watchdog and PID1 timer; the root
service acknowledges only after observing the unique unit's exact StatusText
sequence. The dropped-UID child receives neither NOTIFY_SOCKET nor root
credentials and cannot authenticate as the unit's main PID. Protected pathname
notify sockets are required; abstract-only sockets are unsupported here.

This uses main-process timeout notifications rather than changing RuntimeMaxSec
on an active unit. The distinction follows the [systemd v255 property setter](https://github.com/systemd/systemd/blob/v255/src/core/dbus-service.c)
and [notification handling](https://github.com/systemd/systemd/blob/v255/src/core/service.c).

The fixed setpriv executable clears supplementary groups, sets the admitted
UID/GID, drops capability sets and applies no-new-privileges. Secret launch JSON
is a root-owned, person-group-readable readonly (0440) private credential file passed by
`--launch-credential FILE`; secrets are absent from argv, environment and logs.
The payload receives protocol stdio. Root stderr handling counts and discards
bounded chunks instead of exporting provider diagnostics.

Inside the private network namespace, a bounded loopback TCP bridge forwards only
to a root-configured Unix gateway socket. Hearth's host/machine-bound vsock path
must supply that upstream; SSH identity does not establish gateway identity.
Production provider selection remains disabled pending actual guest filesystem,
Unix socket, proc, network, machine gateway and policy qualification. The explicit
root-service fixture path does not enable a production provider.

`ManagedSession::shutdown` and consuming `join` provide bounded per-session
completion, conservative cleanup evidence, and explicit uncertainty on timeout.
The SSH relay uses safe Tokio owned-pipe constructors and exact-pinned rustix
flag guards, and joins both forwarding tasks. Pipe registration failures also
restore shared descriptor flags. Terminals/nonpipes fail closed; no blocking
stdin worker, deprecated AsyncFd registration or unsafe code is used. Root-daemon global graceful shutdown, listener-failure reconciliation and
full guest lifecycle integration still require qualification.

## Managed native qualification

Native RootService admission verifies a protected whole bundle inventory and a
signed immutable lease. PID1 mounts the held bundle read-only and held person
state parent read-write beneath a root-controlled per-run credential directory.
The bootstrap reopens those canonical mounts, checks both device/inode pairs,
mount-table entries and actual filesystem mount flags, re-verifies the inventory,
then injects runtime admission and the local fresh state path. Vendor code runs
only after the admitted UID/GID, groups and capability drop. Held descriptors
remain owned through successful monitoring and failed-start reconciliation; no
bundle FD must survive into vendor execution. Native units have fixed 1200 MiB,
150% CPU, 128 tasks and 30-second startup bounds.

A launch ACK reports the actual payload PID and decimal kernel start-time string.
Authenticated same-UID, exact-thread/run/epoch `wait_stopped` and `stop_and_wait`
return a receipt only after root unit cleanup and service transport forwarding
join/shutdown. The root wait is bounded at 25 seconds, relay drain at 35 seconds.
EOF, a `stopping:true` response, missing daemon completion or timeout cannot
substitute for a cleanup receipt. Unfinished or uncertain unit/transport barriers
fence same-thread replacements. Direct library sessions retain their explicit
consuming join contract without claiming an externally owned transport is closed.

An existing unit is refused before admission. Later cleanup requires PID1's exact
single executable, transient fragment and protected credential-source provenance,
or confirmed absence. A mismatched unit is left untouched and cleanup remains
uncertain. Unit name or an attempted spawn alone does not establish ownership.

## Verification evidence, 2026-10-18

The current outer-Linux root batch passed **10/10**, zero ignored, in 20.89 seconds.
It includes the three manifest/mount/completion regressions after an observed 3/3 RED run,
the additional existing-unit ownership regression after observed RED (active became
inactive), and the six prior runtime tests. Linux offline/locked release compilation
passed without warnings. After correcting the qualification-only Node socketpair/FIFO
bridge, the three real managed Claude cases passed **3/3**, zero skipped: cancel,
disconnect and ACK-identified adapter crash after an observed running effect as
UID25000. Each retained uncertainty and an absent completion marker, and obtained
an authenticated exact-handle root receipt with all three cleanup flags true.
Cancellation explicitly invokes root StopAndWait and checks effect shutdown before
disconnect; ACP cancellation alone is not qualified. The bridge's orderly EOF/TERM
reaping regressions passed 16/16 after an observed 14/16 RED, with TypeScript passing.
All eight executed qualification inputs matched the freeze and vendor pins stayed
unchanged. These are actual outer-Linux RootService checks, not full native guest
boot, production machine gateway, checkpoint recovery or provider enablement.
Every batch's locked UID/GID25000, home and entire staging path were removed;
independent final checks found zero owned processes/units. Private audit notes and
complete archives were retained. Commit/release and Nix remain blocked. See the
[current verification report](../../docs/experiments/provider-registry-verification-2026-10-18/README.md).

The following paragraphs preserve historical intermediate results.

The original pure-contract compiling stub ran 11 tests with 11 functional
failures. Its implementation then passed the same 11 tests, none ignored or
filtered, using the serialized isolated Linux candidate:

```sh
CARGO_TARGET_DIR=/home/cno.guest/hearth-target \
  cargo test --offline --release --locked -j1 -p hearth-guest-session --test lease
```

A first lock attempt stopped before compilation because an additive stanza used
ambiguous sha2; the parent qualified the existing sha2 0.10.9 reference. That
attempt was not behavioral RED. No dependency lock regeneration was used.

The parent subsequently executed the actual root-launcher compiling stub from a
root-owned executable stage: four runtime tests ran, zero passed, all four failed,
none ignored. Direct launch/renewal cases returned the expected unimplemented
error; daemon cases failed because no service socket was implemented. The earlier
attempt from noexec `/run` ran zero tests and is not RED evidence.

The current Linux implementation compiled offline/locked without warnings. The
parent then ran all four actual root runtime tests: **4 passed, 0 failed,
0 ignored in 19.51 seconds**. These prove the measured UID/GID, cleared groups,
held workspace inode/cwd, private network/bridge, no-new-privileges and readonly
cgroup observations; cancellation and setsid-descendant cleanup; rejection of
wrong kernel UID and a JSON UID shortcut; expiry after daemon death with the
bootstrap SIGSTOPped so PID1 alone enforces the timer; and signed renewal beyond
the original deadline followed by joined cleanup. Post-run checks found **zero
UID-25000 processes and zero owned units**. This is the outer-VM fixture, not an
actual Hearth guest boot or native provider qualification.

The parent subsequently ran the current 12 contract tests GREEN, including
managed model-route immutability and direct expired-active-renewal refusal. The
focused expiry-guard mutation remains separately tracked by the parent.

Before adding synthetic ACP mode, seven public actual-binary stdio tests all ran
and failed (7 RED): no bounded ACP response or BrokenPipe from the unchanged root
probe. The implementation is now installed with fixed `--synthetic-acp
--launch-credential FILE` arguments. It emits bound text/permission callbacks,
creates only `artifact.txt` with exact `qualified\n` bytes after matching one-call
allow, and denies unknown options/cancel/EOF effects. This is a synthetic transport
fixture with no vendor SDK or gateway request; its GREEN run remains pending.

The canonical-layout suite first ran six tests: three passed and three failed
(canonical admission, nested test prefix, empty suffix). The root readonly
credential assertion then ran once and failed on the prior 0640 handoff, after
joined cleanup with zero remaining UID processes/owned units. Exact canonical
admission and a 0440 payload handoff are now implemented; the six layout, twelve
contract, seven ACP and four root suites await current-source combined GREEN.
The earlier four root passes do not establish that newer source's result.

The root runtime tests require explicit authorization, staged immutable binaries,
PID1/cgroupv2, and a dedicated locked non-login fixture account. They may create
only their unique test units and private test directories. Builds and tests share
a serialized target; no VM stop/resize or provider account use is required.

## Remaining enablement gates

Qualify actual guest boot and install the trusted daemon, fixed SSH relay,
verified offline artifact closure, Node24/adapter dependencies, issuer key
provisioning/rotation and machine-bound gateway. Prove native filesystem/proc/
Unix-socket isolation, robust daemon shutdown, authority-journal integration,
gateway attribution/budgets, lifecycle recovery, image qualification and rollback.
The synthetic root fixture is not evidence that current guest images contain
these capabilities. Nix remains independently blocked on authorized dedicated
remote-builder access; no fcnest builder fallback is supplied. No commit, release
or provider enablement follows from these checks.
