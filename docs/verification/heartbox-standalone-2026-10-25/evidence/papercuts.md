- 2026-10-25T19:13:16Z [manual] Standalone Heartbox baseline check of clean input d5d6a58 failed on macOS at terminal.rs:45: rustix OpenptFlags::CLOEXEC is cfg-disabled on Apple (E0599). Dependencies were cached successfully; no production edit made. Private PostgreSQL16.14 socket fixture is running with TCP disabled and durability defaults on. Read-only Lima status may say fcnest Broken when sandbox ha.sock connection is denied; that is not VM failure evidence.
  - Working directory: /Users/cno/hyper-stigmergic-morphogenesisII
# Runtime integration test blocked on session row locks

Follow-up evidence supersedes the watch-guard hypothesis below: the full run
reproduced the same wait after that change, during HTTP collection. Runtime's
selected timer branch awaited a database admission check while its suspended
execution future could itself hold an admission transaction. The checker waited
on the lock whose owner would no longer be polled. Parent changed supervision to
an async monitor future selected alongside execution, so both remain polled.
The controlled public regression holds an external execution admission
transaction across two supervisor ticks, then releases it and requires joined
completion. Evidence: `runtime-supervision-starvation-red.json`,
`runtime-supervision-starvation-pg.txt`, and `runtime-tests-current.log`.

The first serial `heartbox_runtime` run compiled and passed eight tests, then
stalled in `heartbox_http_refuses_anonymous_foreign_owner_and_cookie_csrf_requests`.
The private PG cluster showed one idle-in-transaction session after a session
`FOR UPDATE` query and two blocked sessions. A one-second process sample showed
the test thread parked in Tokio/Mio, so the precise cause was not established by
that sample. Parent changed `runtime::check` to snapshot watch state before its
database await. The selected test then passed (one test, 1.38 s). The initial
owned Cargo/test process group was explicitly interrupted and joined; it did not
complete or pass. Do not represent this single before/after observation as a
deterministic removed-fix proof of the watch-guard hypothesis.

Evidence: `runtime-tests-first.log`, `runtime-watch-deadlock-pg.txt`,
`runtime-watch-deadlock.sample.txt`, `runtime-watch-deadlock-red.json`, and
`runtime-foreign-owner-watch-fixed.log` in this directory.

- 2026-10-25T19:55:43Z [manual] Standalone Heartbox runtime fixture first serial run stalled after eight passing cases. PostgreSQL showed an idle transaction holding a Heartbox session row; sample showed Tokio parked, so cause is not conclusively attributed. Owned test process was interrupted and joined; a selected rerun after watch-state snapshotting passed 1 case in 1.38s. Preserve runtime-watch-deadlock-pg.txt, runtime-watch-deadlock.sample.txt and test logs; bounded removed-fix proof pending.
  - Working directory: /Users/cno/hyper-stigmergic-morphogenesisII
- 2026-10-25T19:55:43Z [manual] The private Heartbox build hit its 1GiB disk reserve and was interrupted before executing new tests. Reclaimed only 82,677,367 bytes of this task target superseded check metadata/interrupted link objects, with task-target-reclamation.json receipt. CLI tests initially hit WouldBlock because inherited shared mock listener accepted a nonblocking stream; corrected accepted-stream blocking mode. macOS rust-objcopy emitted missing libLLVM strip warning although builds/tests succeeded; retain complete logs.
  - Working directory: /Users/cno/hyper-stigmergic-morphogenesisII
- 2026-10-25T19:59:02Z [manual] Second standalone runtime run reproduced the hang despite watch-state snapshotting: real HTTP collection remained running after 13 passing active cases. Supervision awaited an authority DB check inside the selected watchdog branch, suspending execution while it held the same session row lock; each future waited for progress from the other. Replaced this with an async monitor selected alongside continuously polled execution, scoped so cancelled DB monitor work drops before final checks. Preserve runtime-supervision-starvation-pg.txt and red.json; regression proof and final rerun pending.
  - Working directory: /Users/cno/hyper-stigmergic-morphogenesisII
