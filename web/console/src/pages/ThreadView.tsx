import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { Link, useParams } from "react-router";
import { AgentText } from "../components/AgentText";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { parseDiff, statusEntries } from "../diff";
import { ago } from "../format";
import { keys, useMachine, useRefreshChanges, useThread, useThreadActions, useThreads } from "../queries";
import { can } from "../roles";
import {
  type Item,
  type Shown,
  THREAD_STATE,
  acceptsMessages,
  callSummary,
  describeCall,
  fold,
  lastSeq,
  latestChanges,
  timeline,
} from "../threads";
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
  const items = useMemo(() => fold(timeline(live.events)), [live.events]);
  const changes = useMemo(() => latestChanges(live.events), [live.events]);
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
          {t.teammate_handle && (
            <p className="sub small">
              Work for{" "}
              <Link to={`/teammates/${encodeURIComponent(t.team)}/${encodeURIComponent(t.teammate_handle)}`}>
                @{t.teammate_handle}
              </Link>
              , acting as the person who asked.
            </p>
          )}
          {t.preamble && (
            <details className="told small">
              <summary>What @{t.teammate_handle ?? "the teammate"} was told as it started</summary>
              {/* Long: a named, focusable region, so a keyboard can scroll it. */}
              <pre className="output" tabIndex={0} aria-label={`What @${t.teammate_handle ?? "the teammate"} was told`}>
                {t.preamble}
              </pre>
            </details>
          )}
          {t.routine_name && (
            <p className="sub small">
              Started by the routine{" "}
              {t.machine ? (
                <Link to={`/machines/${encodeURIComponent(t.team)}/${encodeURIComponent(t.machine)}/threads#routines`}>
                  {t.routine_name}
                </Link>
              ) : (
                t.routine_name
              )}
              .
            </p>
          )}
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
          <ShownItem
            key={`${item.kind}-${item.seq}-${item.kind === "call" ? item.id : ""}`}
            item={item}
            steer={steer}
            team={t.team}
            onApprove={(call) => actions.approve.mutate(call)}
            onDeny={(call) => actions.deny.mutate(call)}
            deciding={actions.approve.isPending || actions.deny.isPending}
          />
        ))}
        {live.streaming && (
          <li className="j-agent streaming" aria-live="polite">
            <AgentText text={live.streaming} streaming />
          </li>
        )}
      </ol>
      {steer && <MessageForm t={t} onSend={(text) => actions.send.mutateAsync(text)} />}
      <Changes id={t.id} changes={changes} steer={steer} />
      {t.machine && <Subagents t={t} />}
    </>
  );
}

type ItemProps = {
  steer: boolean;
  team: string;
  onApprove: (call: string) => void;
  onDeny: (call: string) => void;
  deciding: boolean;
};

/** Finished tool calls fold into one line; the rest show as they are. */
function ShownItem({ item, ...rest }: { item: Shown } & ItemProps) {
  if (item.kind !== "calls") return <JournalItem item={item} {...rest} />;
  return (
    <li className="j-calls">
      <details>
        <summary className="small">{callSummary(item.calls)}</summary>
        <ol className="journal nested">
          {item.calls.map((c) => (
            <JournalItem key={c.id} item={c} {...rest} />
          ))}
        </ol>
      </details>
    </li>
  );
}

function JournalItem({
  item,
  steer,
  team,
  onApprove,
  onDeny,
  deciding,
}: {
  item: Item;
  steer: boolean;
  team: string;
  onApprove: (call: string) => void;
  onDeny: (call: string) => void;
  deciding: boolean;
}) {
  switch (item.kind) {
    case "user":
      return (
        <li className="j-user">
          {item.to && item.to.length > 0 && (
            <span className="j-to small">To {item.to.map((h) => `@${h}`).join(", ")} · </span>
          )}
          {item.text}
        </li>
      );
    case "mention": {
      const mate = (
        <Link to={`/teammates/${encodeURIComponent(team)}/${encodeURIComponent(item.handle)}`}>@{item.handle}</Link>
      );
      return (
        <li className="j-note small">
          {item.reason ? (
            <>
              Could not ask {mate}: {item.reason}
            </>
          ) : (
            <>
              Asked {mate}
              {item.thread ? (
                <>
                  {" "}
                  · <Link to={`/threads/${encodeURIComponent(item.thread)}`}>its thread</Link>
                </>
              ) : (
                " · waiting in its inbox"
              )}
            </>
          )}
        </li>
      );
    }
    case "agent":
      return (
        <li className="j-agent">
          <AgentText text={item.text} />
        </li>
      );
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
    case "changes":
      return (
        <li className="j-note dim">
          {item.repo
            ? `Recorded the changes: ${item.files} file${item.files === 1 ? "" : "s"} not committed.`
            : "The working directory is not a git repository."}
        </li>
      );
  }
}

/** What the thread changed, from its latest snapshot. Editors can take a
 * fresh one; it reaches every open page through the journal. */
function Changes({
  id,
  changes,
  steer,
}: {
  id: string;
  changes: ReturnType<typeof latestChanges>;
  steer: boolean;
}) {
  const refresh = useRefreshChanges(id);
  const s = changes?.snapshot;
  const files = useMemo(() => parseDiff(s?.diff ?? ""), [s?.diff]);
  const short = (sha?: string | null) => (sha ? sha.slice(0, 7) : "");
  return (
    <section aria-labelledby="changes" className="card">
      <div className="card-head">
        <h2 id="changes">Changes</h2>
        {steer && (
          <button type="button" className="secondary" disabled={refresh.isPending} onClick={() => refresh.mutate()}>
            {refresh.isPending ? "Reading…" : "Refresh"}
          </button>
        )}
      </div>
      {refresh.error && <ErrorNote error={refresh.error} what="the changes" />}
      {!changes && (
        <p className="dim">Nothing recorded yet. A snapshot is taken when a run that used the machine ends.</p>
      )}
      {changes && s && !s.repo && (
        <p className="dim">{s.error ?? "The working directory is not a git repository."}</p>
      )}
      {changes && s?.repo && (
        <>
          <p className="small">
            On <span className="mono">{s.branch}</span> at <span className="mono">{short(s.head)}</span>
            {s.base && (
              <>
                , since <span className="mono">{short(s.base)}</span>
              </>
            )}{" "}
            · recorded {ago(changes.at)}
            {changes.byPerson ? " on request" : " when the run ended"}
          </p>
          {(s.commits ?? []).length > 0 && (
            <>
              <h3 className="small">Commits</h3>
              <ul className="task-list">
                {(s.commits ?? []).map((c) => (
                  <li key={c.sha}>
                    <span className="mono">{short(c.sha)}</span> {c.subject}
                  </li>
                ))}
              </ul>
            </>
          )}
          <h3 className="small">Not committed</h3>
          {(s.status ?? []).length === 0 ? (
            <p className="dim small">Nothing.</p>
          ) : (
            <ul className="task-list">
              {statusEntries(s.status ?? []).map((f) => (
                <li key={f.path}>
                  <span className="tag">{f.state}</span> <span className="mono">{f.path}</span>
                </li>
              ))}
            </ul>
          )}
          {files.length > 0 && (
            <>
              <h3 className="small">Diff{s.base ? " since it started" : ""}</h3>
              {files.map((f) => (
                <details key={f.path} className="diff-file" open={files.length <= 3}>
                  <summary>
                    <span className="mono">{f.path}</span>{" "}
                    <span className="diff-count">
                      <span className="add">+{f.added}</span> <span className="del">−{f.removed}</span>
                    </span>
                  </summary>
                  <pre className="diff">
                    {f.lines.map((l, i) => (
                      <span key={i} className={`dl dl-${l.kind}`}>
                        {l.text}
                        {"\n"}
                      </span>
                    ))}
                  </pre>
                </details>
              ))}
            </>
          )}
          {s.truncated && <p className="dim small">The diff is longer than this; it was cut at 200 KB.</p>}
        </>
      )}
    </section>
  );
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
  // A message that opens with @handle goes to teammates, so it can be sent
  // while this agent works (TM-D8).
  const addressed = /^\s*@[a-z]/.test(text);
  const open = acceptsMessages(t.state) || addressed;
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!text.trim()) return;
    await onSend(text);
    setText("");
  }
  return (
    <form className="card" onSubmit={submit}>
      <Field label="Message" hint="start with @handle to hand it to a teammate instead">
        <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} />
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
