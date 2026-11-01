import { useMemo, type ReactNode } from "react";
import { Check, Circle, CircleAlert, CircleDot, Minus } from "lucide-react";
import { ago } from "../format";
import { contextFrom, progressFrom, type ProgressState, type ProgressTask } from "../telemetry";
import type { ThreadEvent } from "../types";

// After nessa-ui's StatusLabel: a decorative mark carries the colour and the
// word carries the meaning, so a state never rests on colour alone.
const states: Record<ProgressState, { label: string; mark: ReactNode }> = {
  pending: { label: "Pending", mark: <Circle /> },
  in_progress: { label: "In progress", mark: <CircleDot /> },
  done: { label: "Reported done", mark: <Check /> },
  blocked: { label: "Blocked", mark: <CircleAlert /> },
  dropped: { label: "Dropped", mark: <Minus /> },
};
const number = (n: number | null) => n === null ? "Not reported" : n.toLocaleString();
/** A dropped task is not work left to do; it is counted apart. */
const workLeft = (tasks: ProgressTask[]) => tasks.filter(t => t.state !== "dropped");

export function ThreadProgress({ events, connected, error }: { events: ThreadEvent[]; connected: boolean; error: string | null }) {
  const result = useMemo(() => progressFrom(events), [events]);
  if (result.error) return <p className="error" role="alert">{result.error}</p>;
  const p = result.progress;
  if (!p) return null;
  const tasks = p.phases.flatMap(p => p.tasks), work = workLeft(tasks), added = new Set(p.added);
  const done = work.filter(t => t.state === "done").length, dropped = tasks.length - work.length;
  const changes = `${p.added.length ? ` · ${p.added.length} added` : ""}${dropped ? ` · ${dropped} dropped` : ""}`;
  return <details className="thread-progress" open>
    <summary>{`Tasks · ${done}/${work.length} reported done${changes}`}</summary>
    {work.length > 0 && <div className="task-progress-overview">
      <progress className="task-progress-meter" value={done} max={work.length} aria-label="Agent-reported tasks done" />
      <span>{Math.round(done / work.length * 100)}% of tasks</span>
    </div>}
    <p className="small dim">Agent-reported progress, not verified completion. Updated {ago(p.at)}.</p>
    {(!connected || error) && <p className="small error" role="status">Progress may be stale. {error ?? "Reconnecting to the journal…"}</p>}
    {p.phases.map(phase => {
      const left = workLeft(phase.tasks), finished = left.every(t => t.state === "done");
      return <section key={phase.id} aria-label={phase.title}>
        <details className="progress-phase" open={!finished}>
          <summary>{phase.title} <span className="dim small">{left.filter(t => t.state === "done").length}/{left.length}</span></summary>
          <ul>{phase.tasks.map(t => {
            const line = <><span>{t.text}</span>{added.has(t.id) && <span className="progress-added">Added</span>}</>;
            return <li key={t.id} data-task-state={t.state}>
              <span className="progress-state"><span className="progress-mark" aria-hidden="true">{states[t.state].mark}</span>{states[t.state].label}</span>
              <span className="progress-task">
                {t.detail ? <details className="progress-detail"><summary>{line}</summary><p>{t.detail}</p></details> : line}
                {t.reason && <span className="progress-reason">{t.reason}</span>}
              </span>
            </li>;
          })}</ul>
        </details>
      </section>;
    })}
  </details>;
}

export function ContextUsage({ events, connected, threadState }: { events: ThreadEvent[]; connected: boolean; threadState: string }) {
  const state = useMemo(() => contextFrom(events), [events]);
  const compaction = [...events].reverse().find(e => e.kind === "context.compaction");
  const lifecycle = compaction?.payload;
  const context = state.context;
  const input = state.measured ?? context?.input_estimate ?? null;
  const capacity = context?.capacity ?? null;
  const reserve = context?.output_reserve ?? null;
  const completeLifecycle = lifecycle && ["installed", "failed", "cancelled", "fallback"].includes(String(lifecycle.state));
  return <details className="thread-context">
    <summary>Context · {input === null ? "not reported" : `${number(input)}${state.measured === null ? " estimated" : " input tokens"}`}</summary>
    <div className="context-content" tabIndex={0} role="region" aria-label="Request context details">
      {state.error && <p role="alert" className="error">{state.error}</p>}
      {!context ? <p className="dim">No request-local context measurement has been recorded for this thread.</p> : <>
        <p className="small">{context.model} · request {context.model_call} · {state.at === null ? "" : ago(state.at)}</p>
        <p className="small dim">Last assembled request, not a live output-token meter. {state.measured === null ? context.source : "Input tokens reported by the provider for this request; cache tokens counted once."}</p>
        {!connected && <p className="small error" role="status">Disconnected; this measurement may be stale.</p>}
        {capacity !== null && input !== null && <>
          <p><strong>{number(input)}</strong> of {number(capacity)} tokens · {(input / capacity * 100).toFixed(1)}% {state.measured === null ? "estimated" : "reported"}</p>
          <meter min={0} max={capacity} value={Math.min(input, capacity)} aria-label="Last request context occupancy" />
          {input > capacity && <p className="error">Reported/estimated input exceeds configured capacity.</p>}
        </>}
        <dl className="telemetry-facts">
          <dt>Model capacity</dt><dd>{number(capacity)}</dd>
          <dt>Output reserve</dt><dd>{number(reserve)}</dd>
          <dt>Headroom after reserve</dt><dd>{capacity === null || input === null || reserve === null ? "Unknown until capacity and reserve are reported" : `${Math.max(0, capacity - input - reserve).toLocaleString()} tokens${state.measured === null ? " (estimated)" : ""}`}</dd>
          <dt>Auto-compaction threshold</dt><dd>{number(context.compaction_threshold)}</dd>
          <dt>Compaction policy</dt><dd>{context.compaction_policy}</dd>
        </dl>
        <table><caption>Request category estimates · tokens, not billed usage</caption><tbody>
          <tr><th scope="row">System instructions</th><td>{number(context.categories.system)}</td></tr>
          <tr><th scope="row">Tool schemas</th><td>{number(context.categories.tools)}</td></tr>
          <tr><th scope="row">Memory</th><td>{number(context.categories.memory)}</td></tr>
          <tr><th scope="row">Messages, tool results and task state</th><td>{number(context.categories.messages)}</td></tr>
          <tr><th scope="row">Skills</th><td>Not separately reported</td></tr>
        </tbody></table>
      </>}
      {lifecycle && <section aria-label="Memory compaction">
        <h3>Memory compaction · {String(lifecycle.state)}</h3>
        {!completeLifecycle && threadState !== "running" && <p className="error">No committed outcome recorded for this compaction attempt.</p>}
        <p className="small dim">A memory part, not the full context window. No token reduction is inferred.</p>
        {typeof lifecycle.source_bytes === "number" && <p>Source: {lifecycle.source_bytes.toLocaleString()} bytes</p>}
        {typeof lifecycle.summary_bytes === "number" && <p>Stored summary: {lifecycle.summary_bytes.toLocaleString()} bytes</p>}
        {typeof lifecycle.error === "string" && <p className="error">{lifecycle.error}</p>}
        {lifecycle.state === "fallback" && <p className="error">A truncated fallback was stored after summary failures; this is not a successful model summary.</p>}
      </section>}
    </div>
  </details>;
}
