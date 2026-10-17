import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { keys, useMachine, useThread, useThreadActions, useThreads } from "../queries";
import { can } from "../roles";
import { type Item, THREAD_STATE, acceptsMessages, describeCall, lastSeq, timeline } from "../threads";
import type { Thread, ThreadMode } from "../types";
import { useThreadEvents } from "../useThreadEvents";

/** One thread, live: what was said, what the agent ran and what it got,
 * the calls that wait for a person, and how each turn ended. */
export function ThreadView() {
  const { id = "" } = useParams();
  const thread = useThread(id);
  return (
    <>
      {thread.error && <ErrorNote error={thread.error} what="this thread" />}
      {thread.isPending && <p role="status">Loading…</p>}
      {thread.data && <Loaded t={thread.data} />}
    </>
  );
}

function Loaded({ t }: { t: Thread }) {
  const machine = useMachine(t.team, t.machine ?? "");
  const steer = can(machine.data?.my_role, "steer");
  const { live, connected } = useThreadEvents(t.id);
  const actions = useThreadActions(t.id);
  const qc = useQueryClient();
  // The journal moved: the thread's state, mode or tokens may have too.
  const newest = lastSeq(live);
  useEffect(() => {
    if (newest > t.last_seq) void qc.invalidateQueries({ queryKey: keys.thread(t.id) });
  }, [newest, t.last_seq, t.id, qc]);
  const items = useMemo(() => timeline(live.events), [live.events]);
  const s = THREAD_STATE[t.state];
  const busy = t.state === "running" || t.state === "waiting_approval";
  const failed = [actions.approve, actions.deny, actions.cancel, actions.mode, actions.send].find((a) => a.error);

  return (
    <>
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(t.team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        {t.machine ? (
          <>
            <Link to={`/machines/${encodeURIComponent(t.team)}/${encodeURIComponent(t.machine)}`} className="mono">
              {t.machine}
            </Link>{" "}
            <span aria-hidden="true">/</span>{" "}
            <Link to={`/machines/${encodeURIComponent(t.team)}/${encodeURIComponent(t.machine)}/threads`}>Threads</Link>
          </>
        ) : (
          <span className="dim">deleted machine</span>
        )}
      </p>
      <div className="page-head">
        <div>
          <h1>{t.title}</h1>
          <p className="sub">
            <span className={`badge badge-${s.tone}`}>
              <span className="dot" aria-hidden="true" />
              {s.label}
            </span>{" "}
            · {t.tokens_used.toLocaleString()}
            {t.token_budget != null && ` of ${t.token_budget.toLocaleString()}`} tokens · in{" "}
            <span className="mono">{t.workdir}</span>
            {t.verify && (
              <>
                {" "}
                · checked with <span className="mono">{t.verify}</span>
              </>
            )}
            {!connected && <span className="dim"> · reconnecting…</span>}
          </p>
          {t.parent_thread_id && (
            <p className="sub small">
              A subagent of <Link to={`/threads/${encodeURIComponent(t.parent_thread_id)}`}>its parent thread</Link>.
            </p>
          )}
        </div>
        {steer && (
          <div className="head-actions">
            <label className="inline-form">
              Mode{" "}
              <select
                value={t.mode}
                disabled={actions.mode.isPending}
                onChange={(e) => actions.mode.mutate(e.target.value as ThreadMode)}
              >
                <option value="auto">auto</option>
                <option value="ask">ask</option>
              </select>
            </label>
            {busy && (
              <button type="button" className="secondary" onClick={() => actions.cancel.mutate()}>
                Cancel turn
              </button>
            )}
          </div>
        )}
      </div>
      {failed?.error && <ErrorNote error={failed.error} what="that change" />}

      <ol className="journal" aria-label="Thread">
        {items.map((item) => (
          <JournalItem
            key={`${item.kind}-${item.seq}-${item.kind === "call" ? item.id : ""}`}
            item={item}
            steer={steer}
            onApprove={(call) => actions.approve.mutate(call)}
            onDeny={(call) => actions.deny.mutate(call)}
            deciding={actions.approve.isPending || actions.deny.isPending}
          />
        ))}
        {live.streaming && (
          <li className="j-agent streaming" aria-live="polite">
            {live.streaming}
          </li>
        )}
      </ol>
      {steer && <MessageForm t={t} onSend={(text) => actions.send.mutateAsync(text)} />}
      {t.machine && <Subagents t={t} />}
    </>
  );
}

function JournalItem({
  item,
  steer,
  onApprove,
  onDeny,
  deciding,
}: {
  item: Item;
  steer: boolean;
  onApprove: (call: string) => void;
  onDeny: (call: string) => void;
  deciding: boolean;
}) {
  switch (item.kind) {
    case "user":
      return <li className="j-user">{item.text}</li>;
    case "agent":
      return <li className="j-agent">{item.text}</li>;
    case "call":
      return (
        <li className={`j-call call-${item.status}`}>
          <div className="j-call-head">
            <span className="mono">{describeCall(item.tool, item.args)}</span>
            <span className="tag">{CALL_LABEL[item.status]}</span>
          </div>
          {item.status === "pending" && steer && (
            <div className="button-row">
              <button type="button" disabled={deciding} onClick={() => onApprove(item.id)}>
                Approve
              </button>
              <button type="button" className="secondary" disabled={deciding} onClick={() => onDeny(item.id)}>
                Deny
              </button>
            </div>
          )}
          {item.status === "pending" && !steer && <p className="dim small">Waits for an editor of this machine.</p>}
          {item.output !== undefined && (
            <details>
              <summary className="small">Output</summary>
              <pre className="output">{item.output}</pre>
            </details>
          )}
        </li>
      );
    case "verify":
      return (
        <li className={`j-note ${item.passed ? "" : "error"}`}>
          {item.passed ? "Check passed" : `Check failed${item.exit != null ? ` (exit ${item.exit})` : ""}`}:{" "}
          <span className="mono">{item.command}</span>
          {!item.passed && item.output && (
            <details>
              <summary className="small">Output</summary>
              <pre className="output">{item.output}</pre>
            </details>
          )}
        </li>
      );
    case "waiting":
      return (
        <li className="j-note">
          Subagent <Link to={`/threads/${encodeURIComponent(item.agent)}`}>{item.title || "a subagent"}</Link> waits for
          a person: <span className="mono">{item.what}</span>
        </li>
      );
    case "end":
      return (
        <li className={`j-end end-${item.outcome}`}>
          {END_LABEL[item.outcome]}
          {item.reason && `: ${item.reason}`}
        </li>
      );
    case "note":
      return <li className="j-note dim">{item.text}</li>;
  }
}

const CALL_LABEL: Record<Extract<Item, { kind: "call" }>["status"], string> = {
  queued: "queued",
  pending: "waits for approval",
  approved: "approved",
  running: "running",
  done: "done",
  failed: "failed",
  denied: "denied",
  uncertain: "result unknown",
  cancelled: "cancelled",
};

const END_LABEL = {
  completed: "Turn done",
  failed: "Turn failed",
  cancelled: "Turn cancelled",
  stopped: "Turn stopped",
} as const;

function MessageForm({ t, onSend }: { t: Thread; onSend: (text: string) => Promise<unknown> }) {
  const [text, setText] = useState("");
  const open = acceptsMessages(t.state);
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!text.trim()) return;
    await onSend(text);
    setText("");
  }
  return (
    <form className="card" onSubmit={submit}>
      <Field label="Message">
        <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} disabled={!open} />
      </Field>
      <div className="button-row">
        <button type="submit" disabled={!open || !text.trim()}>
          Send
        </button>
        {!open && <span className="dim small">The agent is working or waits for a decision.</span>}
      </div>
    </form>
  );
}

function Subagents({ t }: { t: Thread }) {
  const threads = useThreads(t.team, t.machine ?? "");
  const children = (threads.data ?? []).filter((c) => c.parent_thread_id === t.id);
  if (children.length === 0) return null;
  return (
    <section aria-labelledby="subagents" className="card">
      <h2 id="subagents">Subagents</h2>
      <ul className="task-list">
        {children.map((c) => (
          <li key={c.id}>
            <Link to={`/threads/${encodeURIComponent(c.id)}`}>{c.title}</Link>{" "}
            <span className="tag">{THREAD_STATE[c.state].label}</span>{" "}
            <span className="dim small">{c.tokens_used.toLocaleString()} tokens</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
