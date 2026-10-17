import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  FileDiff,
  PanelRight,
  ShieldAlert,
  Square,
  X,
} from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { AgentText } from "../components/AgentText";
import { ErrorNote } from "../components/ErrorNote";
import { PixelSpinner, STROKE, StatusGlyph, ToolIcon } from "../components/Glyphs";
import { HtmlRenderFrame } from "../components/HtmlRenderFrame";
import { ModeControl } from "../components/ModeControl";
import { useWorkspace } from "../components/Shell";
import { parseDiff, statusEntries } from "../diff";
import { ago } from "../format";
import {
  keys,
  useMachine,
  useRefreshChanges,
  useTeammates,
  useThread,
  useThreadActions,
  useThreads,
} from "../queries";
import { can } from "../roles";
import {
  type Item,
  type Shown,
  THREAD_STATE,
  acceptsMessages,
  callDetail,
  callKind,
  callRow,
  fold,
  lastSeq,
  latestChanges,
  pendingCalls,
  timeline,
  workSummary,
} from "../threads";
import type { Thread, ThreadMode } from "../types";
import { useThreadEvents } from "../useThreadEvents";

/** One thread, live, as a chat (docs/plans/console-c2-chat.md C2-D5): what
 * was said, what the agent ran and showed, how each turn ended; a composer
 * at the bottom, which a call waiting for a decision takes over; and what
 * the thread changed in a panel beside it. */
export function ThreadView() {
  const { id = "" } = useParams();
  const thread = useThread(id);
  return (
    <>
      {thread.error && (
        <div className="page">
          <ErrorNote error={thread.error} what="this thread" />
        </div>
      )}
      {thread.isPending && (
        <p className="loading" role="status">
          Loading…
        </p>
      )}
      {thread.data && <Loaded t={thread.data} />}
    </>
  );
}

type CallItem = Extract<Item, { kind: "call" }>;

function Loaded({ t }: { t: Thread }) {
  const { setTeam } = useWorkspace();
  useEffect(() => setTeam(t.team), [t.team, setTeam]);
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
  // The sidebar's pill follows this thread's state now, not at its next poll.
  useEffect(() => {
    void qc.invalidateQueries({ queryKey: keys.teamThreads(t.team) });
  }, [t.state, t.team, qc]);
  const all = useMemo(() => timeline(live.events), [live.events]);
  const items = useMemo(() => fold(all), [all]);
  const waiting = useMemo(() => pendingCalls(all), [all]);
  const changes = useMemo(() => latestChanges(live.events), [live.events]);
  const [params, setParams] = useSearchParams();
  const panel = params.get("changes") === "1";
  const showPanel = (open: boolean) =>
    setParams(
      (q) => {
        if (open) q.set("changes", "1");
        else q.delete("changes");
        return q;
      },
      { replace: true },
    );
  const list = useRef<HTMLOListElement>(null);
  const { atEnd, toEnd } = useFollow(list, `${items.length}:${live.streaming.length}`);
  const s = THREAD_STATE[t.state];
  const running = t.state === "running";
  const liveCall = all.some((i) => i.kind === "call" && (i.status === "running" || i.status === "approved"));
  const failed = [actions.approve, actions.deny, actions.cancel, actions.mode, actions.send].find((a) => a.error);
  const files = changes?.snapshot.repo ? (changes.snapshot.status ?? []).length : 0;

  return (
    <div className={panel ? "chat with-panel" : "chat"}>
      <div className="chat-main">
        <header className="chat-head">
          <div className="chat-title">
            <h1>{t.title}</h1>
            <p className="chat-meta">
              <span className={`state state-${s.tone}`}>
                <StatusGlyph state={t.state} />
                {s.label}
              </span>
              {t.machine ? (
                <Link to={`/machines/${encodeURIComponent(t.team)}/${encodeURIComponent(t.machine)}`}>{t.machine}</Link>
              ) : (
                <span>deleted machine</span>
              )}
              <span className="mono">{t.workdir}</span>
              <span>
                {t.tokens_used.toLocaleString()}
                {t.token_budget != null && ` of ${t.token_budget.toLocaleString()}`} tokens
              </span>
              {t.verify && (
                <span>
                  checked with <span className="mono">{t.verify}</span>
                </span>
              )}
              {!connected && <span>reconnecting…</span>}
            </p>
          </div>
          <div className="head-actions">
            <button
              type="button"
              className="icon-button"
              aria-label="Changes"
              title="Changes"
              aria-expanded={panel}
              aria-controls="changes-panel"
              onClick={() => showPanel(!panel)}
            >
              <PanelRight size={16} strokeWidth={STROKE} aria-hidden="true" />
              {files > 0 && (
                <span className="count" aria-hidden="true">
                  {files}
                </span>
              )}
            </button>
          </div>
        </header>

        <div className="timeline">
          <Intro t={t} />
          {failed?.error && <ErrorNote error={failed.error} what="that change" />}
          <ol className="journal" aria-label="Thread" ref={list}>
            {items.map((item) => (
              <ShownItem
                key={`${item.kind}-${item.seq}-${item.kind === "call" ? item.id : ""}`}
                item={item}
                steer={steer}
                team={t.team}
                onChanges={() => showPanel(true)}
              />
            ))}
            {live.streaming && (
              <li className="j-agent streaming" aria-live="polite">
                <AgentText text={live.streaming} streaming />
              </li>
            )}
            {running && !live.streaming && !liveCall && (
              <li className="j-working" role="status">
                <PixelSpinner />
                Working…
              </li>
            )}
          </ol>
          {t.machine && <Subagents t={t} />}
        </div>

        <div className="composer-dock">
          {!atEnd && (
            <button type="button" className="to-end" onClick={toEnd}>
              <ArrowDown size={14} strokeWidth={STROKE} aria-hidden="true" />
              Scroll to end
            </button>
          )}
          {!steer ? (
            <p className="composer-note dim small">
              You can watch this thread; an editor of <span className="mono">{t.machine ?? "its machine"}</span> steers
              it.
            </p>
          ) : waiting.length > 0 ? (
            <Approval
              call={waiting[0]}
              count={waiting.length}
              deciding={actions.approve.isPending || actions.deny.isPending}
              onApprove={() => actions.approve.mutate(waiting[0].id)}
              onDeny={() => actions.deny.mutate(waiting[0].id)}
            />
          ) : (
            <Composer
              t={t}
              onSend={(text) => actions.send.mutateAsync(text)}
              onStop={() => actions.cancel.mutate()}
              onMode={(mode) => actions.mode.mutate(mode)}
              modeBusy={actions.mode.isPending}
            />
          )}
        </div>
      </div>

      {panel && (
        <aside id="changes-panel" className="changes-panel" aria-label="What this thread changed">
          <div className="panel-head">
            <button
              type="button"
              className="icon-button"
              aria-label="Close the changes"
              title="Close"
              onClick={() => showPanel(false)}
            >
              <X size={16} strokeWidth={STROKE} aria-hidden="true" />
            </button>
          </div>
          <Changes id={t.id} changes={changes} steer={steer} />
        </aside>
      )}
    </div>
  );
}

/** Follow the end of the thread while the reader is there; once they have
 * scrolled up, stay put and offer a way back (T3 Code's "Scroll to end").
 * The page itself scrolls; the composer is pinned to its bottom. */
function useFollow(list: RefObject<HTMLElement | null>, moved: string) {
  const [atEnd, setAtEnd] = useState(true);
  const following = useRef(true);
  useEffect(() => {
    const onScroll = () => {
      const el = scroller();
      const end = el.scrollTop + window.innerHeight >= el.scrollHeight - 96;
      following.current = end;
      setAtEnd(end);
    };
    window.addEventListener("scroll", onScroll, { passive: true });
    // Pictures, pages and highlighting change the height after a render.
    const grow =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => following.current && toBottom());
    if (list.current) grow?.observe(list.current);
    return () => {
      window.removeEventListener("scroll", onScroll);
      grow?.disconnect();
    };
  }, [list]);
  useLayoutEffect(() => {
    if (following.current) toBottom();
  }, [moved]);
  return {
    atEnd,
    toEnd: () => {
      following.current = true;
      const el = scroller();
      if (typeof el.scrollTo === "function") el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
      else toBottom();
    },
  };
}

const scroller = () => document.scrollingElement ?? document.documentElement;

function toBottom() {
  const el = scroller();
  el.scrollTop = el.scrollHeight;
}

/** Where the thread came from: whose work it is, what it was told, what
 * started it. */
function Intro({ t }: { t: Thread }) {
  if (!t.teammate_handle && !t.preamble && !t.routine_name && !t.parent_thread_id) return null;
  return (
    <div className="intro small">
      {t.teammate_handle && (
        <p className="sub">
          Work for{" "}
          <Link to={`/teammates/${encodeURIComponent(t.team)}/${encodeURIComponent(t.teammate_handle)}`}>
            @{t.teammate_handle}
          </Link>
          , acting as the person who asked.
        </p>
      )}
      {t.preamble && (
        <details className="told">
          <summary>What @{t.teammate_handle ?? "the teammate"} was told as it started</summary>
          {/* Long: a named, focusable region, so a keyboard can scroll it. */}
          <pre className="output" tabIndex={0} aria-label={`What @${t.teammate_handle ?? "the teammate"} was told`}>
            {t.preamble}
          </pre>
        </details>
      )}
      {t.routine_name && (
        <p className="sub">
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
        <p className="sub">
          A subagent of <Link to={`/threads/${encodeURIComponent(t.parent_thread_id)}`}>its parent thread</Link>.
        </p>
      )}
    </div>
  );
}

type ItemProps = { steer: boolean; team: string; onChanges: () => void };

/** Finished tool calls fold into one work summary (Zeron's "Ran 2
 * commands · Edited 1 file"); opened, each is a row. The rest show as they
 * are. */
function ShownItem({ item, ...rest }: { item: Shown } & ItemProps) {
  if (item.kind !== "calls") return <JournalItem item={item} {...rest} />;
  return (
    <li className="j-work">
      <details>
        <summary>
          <ChevronRight className="chevron" size={14} strokeWidth={STROKE} aria-hidden="true" />
          {workSummary(item.calls)}
        </summary>
        <ol className="work-rows">
          {item.calls.map((c) => (
            <JournalItem key={c.id} item={c} {...rest} />
          ))}
        </ol>
      </details>
    </li>
  );
}

/** One call: its kind's icon (or the spinner while it runs), a verb, what
 * it acts on, and its state; the output opens below it. */
function CallRow({ item, steer }: { item: CallItem; steer: boolean }) {
  const { verb, detail } = callRow(item.tool, item.args);
  const live = item.status === "running" || item.status === "approved";
  const bad = ["failed", "uncertain", "denied"].includes(item.status);
  const head = (
    <>
      <span className="work-icon">
        {live ? <PixelSpinner /> : bad ? <CircleAlert size={15} strokeWidth={STROKE} aria-hidden="true" /> : <ToolIcon kind={callKind(item.tool)} />}
      </span>
      <span className="work-verb">{verb}</span>
      <span className="work-detail">{detail}</span>
      {item.status !== "done" && <span className="work-state">{CALL_LABEL[item.status]}</span>}
    </>
  );
  return (
    <li className={`j-call call-${item.status}`}>
      {item.output !== undefined ? (
        <details>
          <summary className="work-row">
            {head}
            <ChevronDown className="chevron" size={13} strokeWidth={STROKE} aria-hidden="true" />
          </summary>
          <pre className="work-output" tabIndex={0} aria-label={`Output of ${verb} ${detail}`}>
            {item.output || "(no output)"}
          </pre>
        </details>
      ) : (
        <div className="work-row">{head}</div>
      )}
      {item.status === "pending" && !steer && <p className="work-note">Waits for an editor of this machine.</p>}
    </li>
  );
}

function JournalItem({ item, steer, team, onChanges }: { item: Item } & ItemProps) {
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
      return <CallRow item={item} steer={steer} />;
    case "render":
      return (
        <li className="j-render">
          <HtmlRenderFrame id={item.id} title={item.title} height={item.height} />
        </li>
      );
    case "verify":
      return (
        <li className={`j-note ${item.passed ? "passed" : "error"}`}>
          {item.passed ? (
            <CircleCheck size={15} strokeWidth={STROKE} aria-hidden="true" />
          ) : (
            <CircleAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
          )}
          <span>
            {item.passed ? "Check passed" : `Check failed${item.exit != null ? ` (exit ${item.exit})` : ""}`}:{" "}
            <span className="mono">{item.command}</span>
            {!item.passed && item.output && (
              <details>
                <summary>Output</summary>
                <pre className="work-output" tabIndex={0} aria-label="Output of the check">
                  {item.output}
                </pre>
              </details>
            )}
          </span>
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
      // A turn that completed ends quietly, as in Zeron and T3 Code.
      if (item.outcome === "completed") return null;
      return (
        <li className={`j-end end-${item.outcome}`}>
          {END_LABEL[item.outcome]}
          {item.reason && `: ${item.reason}`}
        </li>
      );
    case "note":
      return <li className="j-note dim">{item.text}</li>;
    case "changes":
      // Outside a repository there is nothing to review; the panel says so.
      if (!item.repo) return null;
      return (
        <li className="j-changed">
          <span className="changed-title">
            <FileDiff size={15} strokeWidth={STROKE} aria-hidden="true" />
            {item.files} uncommitted {item.files === 1 ? "file" : "files"}
          </span>
          <button type="button" className="ghost small" onClick={onChanges}>
            View changes
          </button>
        </li>
      );
  }
}

/** A call waiting for a decision takes the composer's place (T3 Code's
 * approval panel): what it would run, and Deny or Approve. */
function Approval({
  call,
  count,
  deciding,
  onApprove,
  onDeny,
}: {
  call: CallItem;
  count: number;
  deciding: boolean;
  onApprove: () => void;
  onDeny: () => void;
}) {
  const id = useId();
  return (
    <section className="composer approval" aria-labelledby={id}>
      <div className="approval-head">
        <ShieldAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
        <span>Approval needed</span>
        {count > 1 && <span className="approval-count">1 of {count}</span>}
      </div>
      <h2 id={id}>
        Run <span className="mono">{call.tool}</span>?
      </h2>
      <pre className="approval-detail" tabIndex={0} aria-label="What it would run">
        {callDetail(call.tool, call.args)}
      </pre>
      <div className="approval-actions">
        <button type="button" className="secondary small" disabled={deciding} onClick={onDeny}>
          Deny
        </button>
        <button type="button" className="small" disabled={deciding} onClick={onApprove}>
          Approve
        </button>
      </div>
    </section>
  );
}

/** The handle being typed at the end of the message: `rev` of "ask @rev".
 * Handles that open a message address it to teammates; one in passing asks
 * them too (TM-D8). */
function typingMention(text: string): string | null {
  const m = /(?:^|\s)@([a-z0-9-]*)$/.exec(text);
  return m ? m[1] : null;
}

/** The composer (C2-D5): Enter sends, Shift+Enter starts a new line, Stop
 * ends the turn. A message that opens with @handle goes to teammates, so it
 * can be sent while this agent works (TM-D8); typing @ suggests them, and
 * Enter or Tab takes the first. */
function Composer({
  t,
  onSend,
  onStop,
  onMode,
  modeBusy,
}: {
  t: Thread;
  onSend: (text: string) => Promise<unknown>;
  onStop: () => void;
  onMode: (mode: ThreadMode) => void;
  modeBusy: boolean;
}) {
  const [text, setText] = useState("");
  const box = useRef<HTMLTextAreaElement>(null);
  const field = useId();
  const mates = useTeammates(t.team);
  const addressed = /^\s*@[a-z]/.test(text);
  const busy = t.state === "running" || t.state === "waiting_approval";
  const open = acceptsMessages(t.state) || addressed;
  const typing = typingMention(text);
  const suggestions =
    typing === null
      ? []
      : (mates.data ?? [])
          .map((m) => m.handle)
          .filter((h) => h.startsWith(typing) && h !== typing)
          .slice(0, 5);

  function complete(handle: string) {
    setText(text.replace(/@[a-z0-9-]*$/, `@${handle} `));
    box.current?.focus();
  }
  async function send() {
    if (!open || !text.trim()) return;
    await onSend(text);
    setText("");
  }
  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.nativeEvent.isComposing) return;
    if ((e.key === "Enter" || e.key === "Tab") && !e.shiftKey && suggestions.length > 0) {
      e.preventDefault();
      complete(suggestions[0]);
    } else if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }
  return (
    <form
      className="composer"
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        void send();
      }}
    >
      <label htmlFor={field} className="visually-hidden">
        Message
      </label>
      <textarea
        id={field}
        ref={box}
        rows={2}
        value={text}
        placeholder={busy ? "Working… @handle hands a message to a teammate" : "Ask anything, or @handle a teammate"}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={onKey}
      />
      {suggestions.length > 0 && (
        <div className="mentions" role="group" aria-label="Teammates">
          {suggestions.map((h) => (
            <button
              key={h}
              type="button"
              className="quiet small"
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => complete(h)}
            >
              @{h}
            </button>
          ))}
        </div>
      )}
      <div className="composer-foot">
        <ModeControl mode={t.mode} disabled={modeBusy} onChange={onMode} />
        <span className="composer-status" />
        {busy && (
          <button type="button" className="round stop" aria-label="Stop" title="Stop" onClick={onStop}>
            <Square size={11} strokeWidth={0} fill="currentColor" aria-hidden="true" />
          </button>
        )}
        <button type="submit" className="round send" aria-label="Send" title="Send" disabled={!open || !text.trim()}>
          <ArrowUp size={16} strokeWidth={2} aria-hidden="true" />
        </button>
      </div>
    </form>
  );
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
    <section aria-labelledby="changes" className="panel-section">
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

const CALL_LABEL: Record<CallItem["status"], string> = {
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

function Subagents({ t }: { t: Thread }) {
  const threads = useThreads(t.team, t.machine ?? "");
  const children = (threads.data ?? []).filter((c) => c.parent_thread_id === t.id);
  if (children.length === 0) return null;
  return (
    <section aria-labelledby="subagents" className="subagents">
      <h2 id="subagents" className="small">
        Subagents
      </h2>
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
