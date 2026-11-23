import { useState } from "react";
import { ago, timestamp } from "../format";
import { useRedactionActions } from "../queries";
import type { RedactionCounts, RedactionProfileStatus, RedactionRun, RedactionRunState } from "../types";
import { Dialog } from "./Dialog";
import { ErrorNote } from "./ErrorNote";

// Parts shared by the Redaction page and a run's page (instance admins only;
// docs/plans/historical-redaction.md).

const RUN_STATE: Record<RedactionRunState, { label: string; tone: "ok" | "busy" | "idle" | "warn" }> = {
  queued: { label: "Queued", tone: "idle" },
  running: { label: "Running", tone: "busy" },
  paused: { label: "Paused", tone: "idle" },
  cancelling: { label: "Cancelling", tone: "busy" },
  cancelled: { label: "Cancelled", tone: "idle" },
  completed: { label: "Completed", tone: "ok" },
  failed: { label: "Failed", tone: "warn" },
};

export function RunBadge({ state }: { state: RedactionRunState }) {
  const s = RUN_STATE[state];
  return (
    <span className={`badge badge-${s.tone}`}>
      <span className="dot" aria-hidden="true" />
      {s.label}
    </span>
  );
}

const PROFILE_STATUS: Record<RedactionProfileStatus, { label: string; tone: "ok" | "idle" }> = {
  draft: { label: "Draft", tone: "idle" },
  published: { label: "Published", tone: "ok" },
  retired: { label: "Retired", tone: "idle" },
};

export function ProfileBadge({ status }: { status: RedactionProfileStatus }) {
  const s = PROFILE_STATUS[status];
  return (
    <span className={`badge badge-${s.tone}`}>
      <span className="dot" aria-hidden="true" />
      {s.label}
    </span>
  );
}

/** Items rewritten, over every table. */
export function redacted(counts: RedactionCounts): number {
  return Object.values(counts.tables ?? {}).reduce((sum, t) => sum + t.redacted, 0);
}

/** A run's shards done of all, and which pass it is on. */
export function RunProgress({ run }: { run: RedactionRun }) {
  const done = run.shards.completed + run.shards.failed + run.shards.cancelled;
  return (
    <div className="redaction-progress">
      <progress value={done} max={Math.max(run.shards.total, 1)} aria-label={`Shards done for ${run.profile_name}`} />
      <span className="dim small">
        {run.shards.total === 0
          ? "Not started"
          : `${done} of ${run.shards.total} shards · ${run.pass === 1 ? "first pass" : "catch-up"}`}
      </span>
    </div>
  );
}

/** Pause, resume and cancel, as the run's state allows. Cancelling asks first. */
export function RunControls({ run }: { run: RedactionRun }) {
  const { run: act } = useRedactionActions();
  const [cancelling, setCancelling] = useState(false);
  const pending = act.isPending;
  const canCancel = run.state === "queued" || run.state === "running" || run.state === "paused";
  return (
    <>
      <div className="button-row">
        {run.state === "running" && (
          <button
            type="button"
            className="secondary small"
            disabled={pending}
            onClick={() => act.mutate({ id: run.id, action: "pause" })}
          >
            Pause
          </button>
        )}
        {run.state === "paused" && (run.shards.uncertain ?? 0) > 0 && <p>Some batches are uncertain and require reconciliation before continuing.</p>}
        {run.state === "paused" && (run.shards.uncertain ?? 0) === 0 && (
          <button
            type="button"
            className="secondary small"
            disabled={pending}
            onClick={() => act.mutate({ id: run.id, action: "resume" })}
          >
            Resume
          </button>
        )}
        {canCancel && (
          <button type="button" className="secondary small" disabled={pending} onClick={() => setCancelling(true)}>
            Cancel
          </button>
        )}
      </div>
      {act.error && !cancelling && <ErrorNote error={act.error} what="the run" />}
      <Dialog open={cancelling} onClose={() => setCancelling(false)} title="Cancel this run?">
        {cancelling && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              act.mutate({ id: run.id, action: "cancel" }, { onSuccess: () => setCancelling(false) });
            }}
          >
            <p>
              Workers stop at their next write. What the run already replaced stays replaced; the rest keeps its
              original text until another run.
            </p>
            {act.error && <ErrorNote error={act.error} what="the run" />}
            <footer className="dialog-foot">
              <button type="button" className="secondary" onClick={() => setCancelling(false)}>
                Keep running
              </button>
              <button type="submit" className="danger" data-autofocus disabled={pending}>
                {pending ? "Cancelling…" : "Cancel run"}
              </button>
            </footer>
          </form>
        )}
      </Dialog>
    </>
  );
}

/** What a redaction cannot reach, said plainly. */
export function NotReached({ run }: { run?: RedactionRun }) {
  const finished = run?.finished_at_unix ?? null;
  return (
    <section className="card not-reached" aria-labelledby="not-reached">
      <h2 id="not-reached">Not reached</h2>
      <p>
        A redaction rewrites what Hearth stores. It cannot reach PostgreSQL's own copies: base backups and WAL archives
        still hold the original text until they expire, and so do old row versions until they are vacuumed. The audit
        log is not scanned.
      </p>
      {finished !== null && (
        <p className="dim">
          This run finished <span title={timestamp(finished)}>{ago(finished)}</span>
          {run?.finished_lsn && (
            <>
              {" "}
              with the WAL at <span className="mono">{run.finished_lsn}</span>
            </>
          )}
          : backups taken and WAL written before then may still hold what it replaced.
        </p>
      )}
    </section>
  );
}
