# Autonomous fleet coordinator wakeup — 2026-10-27

Status: implementation and qualification in progress; no live pass claimed.

Settled nonempty item batches on active fleets are delivered as durable system
`fleet.ready` inputs through the existing recovery scan. The event and normal
thread lease claim commit together. A batch is identified by fleet ID and its
append-only admitted item count; repeated scans and Control instances share that
claim. A crash after commit is recovered through the existing expired run lease.

Only idle built-in coordinators whose latest terminal event is `turn.completed`
can wake. Current initiating-person access, ancestry budgets, workspace review
blocks and configured models still gate execution. Busy/approval-paused threads
leave the notification pending. Cancelled/failed/stopped turns are not restarted.
Failed/uncertain/cancelled item outcomes are reported accurately; notification
neither replays workers nor proves cleanup. New admitted batches can wake again.

The new driver retains the prior native publication/receipt/absence checks and
removes its operator completion-message fallback. Final acceptance additionally
requires exactly one initial person message, exactly one system wakeup naming the
two-item fleet, a successful subsequent coordinator turn, status/source inspection
and fleet sealing after that event. Source and tool journals remain review evidence.

No global model prompt or tool schema changes are intended. The notification is
journal data, and its system origin is retained in the protocol and console.
