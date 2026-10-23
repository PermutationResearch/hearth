import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  Columns2,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  FileDiff,
  PanelRight,
  Search,
  ShieldAlert,
  Square,
  X,
} from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { AgentText } from "../components/AgentText";
import { ConversationFind } from "../components/ConversationFind";
import { DiffReview } from "../components/DiffReview";
import { ContextUsage, ThreadProgress } from "../components/ThreadTelemetry";
import { providerLabel } from "../components/ProviderField";
import { ErrorNote } from "../components/ErrorNote";
import { useMedia, useOverlay } from "../components/useOverlay";
import { PixelSpinner, STROKE, StatusGlyph, ToolIcon } from "../components/Glyphs";
import { HtmlRenderFrame } from "../components/HtmlRenderFrame";
import { ModeControl } from "../components/ModeControl";
import { QuestionCard } from "../components/QuestionCard";
import { RuleLine } from "../components/RuleLine";
import { useWorkspace } from "../components/Shell";
import { statusEntries } from "../diff";
import { questionsFrom } from "../questions";
import { ago } from "../format";
import {
  keys,
  useMachine,
  useMe,
  useNativePermissionDecision,
  useNativePermissions,
  useRefreshChanges,
  useTeammates,
  useThread,
  useThreadActions,
  useThreads,
} from "../queries";
import { can } from "../roles";
import {
  type Item,
  type NativePermissionItem,
  type NativeScope,
  type NativeStatus,
  type RecordedChanges,
  type Shown,
  THREAD_STATE,
  acceptsMessages,
  callDetail,
  callKind,
  callRow,
  fold,
  itemKey,
  lastSeq,
  latestChanges,
  nativeScope,
  pendingCalls,
  timeline,
  workSummary,
} from "../threads";
import type { NativePermission, Thread, ThreadMode } from "../types";
import { useThreadEvents } from "../useThreadEvents";

/** One thread, live, as a chat (docs/plans/console-c2-chat.md C2-D5): what
 * was said, what the agent ran and showed, how each turn ended; a composer
 * at the bottom, which a call waiting for a decision takes over; and what
 * the thread changed in a panel beside it. */
export function ThreadView() {
  const { id = "" } = useParams();
  const me = useMe();
  if (!me.data) return <p role="status" className="loading">Loading…</p>;
  return <ThreadWorkspace key={me.data.user.id} id={id} />;
}

function ThreadWorkspace({ id }: { id: string }) {
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const compared = params.get("compare");
  const compare = compared && compared !== id ? compared : null;
  const [tabs, setTabs] = useState([{ id, title: "Thread" }]);
  const [drafts, setDrafts] = useState<Map<string, string>>(() => new Map());
  const [showSide, setShowSide] = useState(false);
  useEffect(() => {
    setTabs((old) => {
      const missing = [id, ...(compare ? [compare] : [])].filter((key) => !old.some((t) => t.id === key));
      return missing.length ? [...old, ...missing.map((key) => ({ id: key, title: key.slice(0, 8) }))] : old;
    });
  }, [id, compare]);
  const title = useCallback((key: string, value: string) => {
    setTabs((old) => {
      const existing = old.find((t) => t.id === key);
      if (!existing) return [...old, { id: key, title: value }];
      return existing.title === value ? old : old.map((t) => t.id === key ? { ...t, title: value } : t);
    });
  }, []);
  const choose = (key: string) => {
    const next = new URLSearchParams(params);
    if (key === compare) next.set("compare", id);
    next.delete("changes"); next.delete("compareChanges");
    setShowSide(false);
    navigate(`/threads/${encodeURIComponent(key)}${next.size ? `?${next}` : ""}`);
  };
  const compareWith = (key: string) => {
    if (key === id) return;
    setParams((q) => { q.set("compare", key); q.delete("compareChanges"); return q; });
    setShowSide(true);
  };
  const close = (key: string) => {
    if (drafts.get(key)?.trim() && !window.confirm("Discard this thread's unsent draft?")) return;
    const remaining = tabs.filter((t) => t.id !== key);
    setTabs(remaining);
    setDrafts((old) => { const next = new Map(old); next.delete(key); return next; });
    if (key === id) {
      const next = compare ?? remaining[remaining.length - 1]?.id;
      setShowSide(false);
      navigate(next ? `/threads/${encodeURIComponent(next)}` : "/");
    } else if (key === compare) {
      setParams((q) => { q.delete("compare"); q.delete("compareChanges"); return q; });
      setShowSide(false);
    }
  };
  return (
    <div className="thread-workspace" data-phone-pane={compare && showSide ? "side" : "main"}>
      <nav className="thread-tabs" aria-label="Open threads">
        <div className="thread-tab-list">
        {tabs.map((tab) => <div key={tab.id} className="thread-tab" data-active={tab.id === id || undefined}>
          <button type="button" className="quiet small" aria-current={tab.id === id ? "page" : undefined} onClick={() => choose(tab.id)}>
            {tab.title}{tab.id === compare && <span className="dim"> · side view</span>}
          </button>
          <button type="button" className="icon-button" aria-label={`Close ${tab.title}`} onClick={() => close(tab.id)}>
            <X size={13} strokeWidth={STROKE} aria-hidden="true" />
          </button>
        </div>)}
        </div>
        {tabs.length > 1 && <label className="compare-picker small">
          <Columns2 size={14} strokeWidth={STROKE} aria-hidden="true" />
          <span className="visually-hidden">Compare with thread</span>
          <select aria-label="Compare with thread" value={compare ?? ""} onChange={(e) => {
            if (e.target.value) compareWith(e.target.value);
            else { setParams((q) => { q.delete("compare"); q.delete("compareChanges"); return q; }); setShowSide(false); }
          }}>
            <option value="">Single view</option>
            {tabs.filter((t) => t.id !== id).map((t) => <option key={t.id} value={t.id}>{t.title}</option>)}
          </select>
        </label>}
        {compare && <button type="button" className="quiet small phone-pane-toggle" onClick={() => setShowSide((old) => !old)}>
          {showSide ? "Show main thread" : "Show side thread"}
        </button>}
      </nav>
      <div className={compare ? "thread-panes is-split" : "thread-panes"}>
        {[id, ...(compare ? [compare] : [])].map((key) => <ThreadPane key={key} id={key} secondary={key !== id}
          onTitle={title} onCompare={compareWith} draft={drafts.get(key) ?? ""}
          onDraft={(text) => setDrafts((old) => new Map(old).set(key, text))} />)}
      </div>
    </div>
  );
}

interface PaneProps {
  secondary: boolean;
  draft: string;
  onDraft: (text: string) => void;
  onCompare: (id: string) => void;
}

function ThreadPane({ id, onTitle, ...props }: { id: string; onTitle: (id: string, title: string) => void } & PaneProps) {
  const thread = useThread(id);
  useEffect(() => { if (thread.data) onTitle(id, thread.data.title); }, [id, thread.data?.title, onTitle]);
  return (
    <section className="thread-pane" data-secondary={props.secondary || undefined} aria-label={thread.data?.title ?? "Thread"}>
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
      {thread.data && !thread.error && <Loaded t={thread.data} {...props} />}
    </section>
  );
}

type CallItem = Extract<Item, { kind: "call" }>;

function Loaded({ t, secondary, draft, onDraft, onCompare }: { t: Thread } & PaneProps) {
  const { setTeam } = useWorkspace();
  useEffect(() => { if (!secondary) setTeam(t.team); }, [t.team, setTeam, secondary]);
  const machine = useMachine(t.team, t.machine ?? "");
  const me = useMe();
  const edit = can(machine.data?.my_role, "steer");
  const steer = edit && me.data?.user.id === t.started_by;
  const { live, connected, error: historyError } = useThreadEvents(t.id);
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
  const [finding, setFinding] = useState(false);
  const [query, setQuery] = useState("");
  const items = useMemo(() => query.trim() ? all : fold(all), [all, query]);
  const waiting = useMemo(() => pendingCalls(all), [all]);
  const changes = useMemo(() => latestChanges(live.events), [live.events]);
  const [params, setParams] = useSearchParams();
  const panelKey = secondary ? "compareChanges" : "changes";
  const panel = params.get(panelKey) === "1";
  const panelId = useId();
  const changesHeading = useId();
  const findButton = useRef<HTMLButtonElement>(null);
  const showPanel = (open: boolean) =>
    setParams(
      (q) => {
        if (open) q.set(panelKey, "1");
        else q.delete(panelKey);
        return q;
      },
      { replace: true },
    );
  // Below 1024px the panel covers the thread: modal while open (A20).
  const sheet = useRef<HTMLElement>(null);
  const chatMain = useRef<HTMLDivElement>(null);
  const covers = useMedia("(max-width: 1023px)");
  useOverlay(panel && covers, sheet, chatMain, () => showPanel(false));
  const list = useRef<HTMLOListElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const { atEnd, toEnd } = useFollow(scroll, list, `${items.length}:${live.streaming.length}`, !!query.trim());
  const s = THREAD_STATE[t.state];
  const running = t.state === "running";
  const liveCall = all.some((i) => i.kind === "call" && (i.status === "running" || i.status === "approved"));
  const failed = [actions.approve, actions.deny, actions.answer, actions.cancel, actions.mode, actions.send].find((a) => a.error);
  // A question the agent asked (the `ask` tool) is answered, not approved.
  const questions = waiting[0]?.tool === "ask" ? questionsFrom(waiting[0].args) : null;
  const files = changes?.snapshot.repo ? (changes.snapshot.status ?? []).length : 0;

  return (
    <div className={panel ? "chat with-panel" : "chat"} onKeyDownCapture={(e) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "f") {
        e.preventDefault(); setFinding(true);
      }
    }}>
      <div ref={chatMain} className="chat-main">
        <header className="chat-head">
          <div className="chat-title">
            <h1>{t.title}</h1>
            <div className="chat-meta">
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
              <span title="Start a new thread to change its provider">Provider: {providerLabel(t.provider ?? "builtin")}</span>
              <Usage t={t} />
              <ContextUsage events={live.events} connected={connected} threadState={t.state} />
              {t.verify && (
                <span>
                  checked with <span className="mono">{t.verify}</span>
                </span>
              )}
              {!connected && <span>reconnecting…</span>}
            </div>
          </div>
          <div className="head-actions">
            <button ref={findButton} type="button" className="icon-button" aria-label="Find in conversation" title="Find in conversation" aria-expanded={finding} onClick={() => {
              if (finding) setQuery("");
              setFinding((old) => !old);
            }}>
              <Search size={16} strokeWidth={STROKE} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button"
              aria-label="Changes"
              title="Changes"
              aria-expanded={panel}
              aria-controls={panelId}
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

        {finding && <ConversationFind items={all} streaming={live.streaming} list={list}
          complete={connected && newest >= t.last_seq} error={historyError} query={query} onQuery={setQuery}
          onClose={() => { setFinding(false); setQuery(""); findButton.current?.focus(); }} />}

        <ThreadProgress events={live.events} connected={connected && newest >= t.last_seq} error={historyError} />
        <div className="timeline" ref={scroll} tabIndex={0} role="region" aria-label="Conversation history">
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
              <li className="j-agent streaming" aria-live="polite" data-search-key="streaming">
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
          {t.machine && <Subagents t={t} onCompare={onCompare} />}
        </div>

        <div className="composer-dock">
          {!atEnd && (
            <button type="button" className="to-end" onClick={toEnd}>
              <ArrowDown size={14} strokeWidth={STROKE} aria-hidden="true" />
              Scroll to end
            </button>
          )}
          {isNative(t.provider) && (
            <NativeApprovals
              t={t}
              steer={steer}
              scope={nativeScope(live.events)}
              caughtUp={newest >= t.last_seq}
              events={live.events.filter((e) => e.kind.startsWith("provider.permission.")).length}
            />
          )}
          {t.requires_verify_review ? (
            <div className="composer-note small" role="status">
              <p>This legacy thread has an unreviewed teammate verification command and cannot continue.
                A machine owner must review the teammate's command, then start a new thread. History is unchanged.</p>
              {edit && (running || t.state === "waiting_approval") && (
                <button type="button" className="secondary" disabled={actions.cancel.isPending} onClick={() => actions.cancel.mutate()}>Stop</button>
              )}
            </div>
          ) : t.requires_workspace_migration ? (
            <div className="composer-note small" role="status">
              <p>
                This legacy thread uses the shared root workspace and cannot continue. An operator must migrate
                the chosen files and their ownership to an owned directory, then create a new thread there.
                Its files, working directory, memory and history have not been moved or rewritten.
              </p>
              {edit && (running || t.state === "waiting_approval") && (
                <button type="button" className="secondary" disabled={actions.cancel.isPending} onClick={() => actions.cancel.mutate()}>
                  Stop
                </button>
              )}
            </div>
          ) : !steer ? (
            <div className="composer-note dim small">
              <p>You can watch this thread; only its starter can message, approve, deny or change its mode.</p>
              {edit && (running || t.state === "waiting_approval") && (
                <button type="button" className="secondary" disabled={actions.cancel.isPending} onClick={() => actions.cancel.mutate()}>
                  Stop
                </button>
              )}
            </div>
          ) : questions ? (
            <QuestionCard
              questions={questions}
              count={waiting.length}
              busy={actions.answer.isPending || actions.deny.isPending}
              onAnswer={(answers) => actions.answer.mutate({ call: waiting[0].id, answers })}
              onDecline={() => actions.deny.mutate(waiting[0].id)}
            />
          ) : waiting.length > 0 ? (
            <Approval
              call={waiting[0]}
              t={t}
              login={me.data?.login ?? "Account not reported"}
              count={waiting.length}
              deciding={actions.approve.isPending || actions.deny.isPending}
              onApprove={() => actions.approve.mutate(waiting[0].id)}
              onDeny={() => actions.deny.mutate(waiting[0].id)}
            />
          ) : (
            <Composer
              t={t}
              text={draft}
              setText={onDraft}
              files={changes?.snapshot.repo ? statusEntries(changes.snapshot.status ?? []).map((f) => f.path) : []}
              login={me.data?.login ?? "Account not reported"}
              onSend={(text) => actions.send.mutateAsync(text)}
              onStop={() => actions.cancel.mutate()}
              onMode={(mode) => actions.mode.mutate(mode)}
              modeBusy={actions.mode.isPending}
            />
          )}
        </div>
      </div>

      {panel && (
        <aside ref={sheet} id={panelId} className="changes-panel" aria-label="What this thread changed" tabIndex={-1}>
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
          <Changes id={t.id} heading={changesHeading} changes={changes} steer={edit && !t.requires_workspace_migration && !t.requires_verify_review} />
        </aside>
      )}
    </div>
  );
}

/** Each pane follows only its own scroll position, never another thread's. */
function useFollow(scroll: RefObject<HTMLElement | null>, list: RefObject<HTMLElement | null>, moved: string, paused: boolean) {
  const [atEnd, setAtEnd] = useState(true);
  const following = useRef(true);
  useEffect(() => {
    const el = scroll.current;
    if (!el) return;
    const onScroll = () => {
      const end = el.scrollTop + el.clientHeight >= el.scrollHeight - 96;
      following.current = end;
      setAtEnd(end);
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    const grow =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => {
        if (following.current && !paused) el.scrollTop = el.scrollHeight;
      });
    if (list.current) grow?.observe(list.current);
    return () => {
      el.removeEventListener("scroll", onScroll);
      grow?.disconnect();
    };
  }, [scroll, list, paused]);
  useLayoutEffect(() => {
    const el = scroll.current;
    if (el && following.current && !paused) el.scrollTop = el.scrollHeight;
  }, [moved, scroll, paused]);
  return {
    atEnd,
    toEnd: () => {
      following.current = true;
      const el = scroll.current;
      if (el) el.scrollTop = el.scrollHeight;
    },
  };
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
function CallRow({ item, steer, team }: { item: CallItem; steer: boolean; team: string }) {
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
    <li className={`j-call call-${item.status}`} data-search-key={itemKey(item)}>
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
      {item.rule && (item.status === "pending" || item.status === "denied") && (
        <RuleLine rule={item.rule} verb={item.rule.decision === "deny" ? "Refused" : "Held"} team={team} />
      )}
      {item.status === "pending" && !steer && <p className="work-note">Waits for the thread starter.</p>}
    </li>
  );
}

function JournalItem({ item, steer, team, onChanges }: { item: Item } & ItemProps) {
  switch (item.kind) {
    case "user":
      return (
        <li className="j-user" data-search-key={itemKey(item)}>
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
        <li className="j-note small" data-search-key={itemKey(item)}>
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
        <li className="j-agent" data-search-key={itemKey(item)}>
          <AgentText text={item.text} />
        </li>
      );
    case "call":
      return <CallRow item={item} steer={steer} team={team} />;
    case "render":
      return (
        <li className="j-render">
          <HtmlRenderFrame id={item.id} title={item.title} height={item.height} />
        </li>
      );
    case "verify":
      return (
        <li className={`j-note ${item.passed ? "passed" : "error"}`} data-search-key={itemKey(item)}>
          {item.passed ? (
            <CircleCheck size={15} strokeWidth={STROKE} aria-hidden="true" />
          ) : (
            <CircleAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
          )}
          <span>
            {item.passed ? "Check passed" : `Check failed${item.exit != null ? ` (exit ${item.exit})` : ""}`}:{" "}
            <span className="mono">{item.command}</span>
            {item.output && (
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
        <li className="j-note" data-search-key={itemKey(item)}>
          Subagent <Link to={`/threads/${encodeURIComponent(item.agent)}`}>{item.title || "a subagent"}</Link> waits for
          a person: <span className="mono">{item.what}</span>
          {item.rule && <RuleLine rule={item.rule} verb="Held" team={team} className="small" />}
        </li>
      );
    case "end":
      // A turn that completed ends quietly, as in Zeron and T3 Code.
      if (item.outcome === "completed") return null;
      return (
        <li className={`j-end end-${item.outcome}`} data-search-key={itemKey(item)}>
          {END_LABEL[item.outcome]}
          {item.reason && `: ${item.reason}`}
        </li>
      );
    case "note":
      return <li className="j-note dim" data-search-key={itemKey(item)}>{item.text}</li>;
    // Native providers report; only Hearth's own records verify (C13).
    case "native-tool":
      return (
        <li className="j-note" data-search-key={itemKey(item)}>
          <span className="mono">{item.title || item.call}</span>{" "}
          <span className="dim">{`Reported ${item.status || "an update"} · not verified by Hearth`}</span>
        </li>
      );
    case "native-status":
      return (
        <li className="j-note dim" data-search-key={itemKey(item)}>
          {nativeStatusText(item)}
        </li>
      );
    case "native-permission":
      return (
        <li className="j-note" data-search-key={itemKey(item)}>
          Native permission: <span className="mono">{item.title || item.call}</span>{" "}
          <span className="dim">{NATIVE_PERMISSION_LABEL[item.status](item.decision)}</span>
        </li>
      );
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

const isNative = (provider?: string) => provider === "codex" || provider === "claude_agent";
const sameScope = (s: NativeScope | null, p: NativePermission) =>
  !!s && s.session === p.session && s.run === p.run && s.epoch === p.epoch;

/** A native provider's permission requests, from Hearth's durable record
 * (C13). Deciding records the person's answer for the current session only;
 * delivery to the provider is a later, unconfirmed step, and this says so.
 * Buttons wait until the live journal has reached the thread's recorded
 * watermark, so stale history never authorizes a decision. */
function NativeApprovals({
  t,
  steer,
  scope,
  caughtUp,
  events,
}: {
  t: Thread;
  steer: boolean;
  scope: NativeScope | null;
  caughtUp: boolean;
  /** Permission events seen live: a change means the record changed. */
  events: number;
}) {
  const permissions = useNativePermissions(t.id);
  const decide = useNativePermissionDecision(t.id);
  const qc = useQueryClient();
  useEffect(() => {
    if (events > 0) void qc.invalidateQueries({ queryKey: keys.permissions(t.id) });
  }, [events, t.id, qc]);
  const all = permissions.data ?? [];
  const open = all.filter((p) => p.actionable);
  // Earlier sessions' decisions stay in the journal, not above the composer.
  const decided = all.filter((p) => p.decision && !p.invalidated_reason && sameScope(scope, p));
  if (!open.length && !decided.length && !decide.error) return null;
  return (
    <>
      {decide.error && <ErrorNote error={decide.error} what="the native decision" />}
      {decided.map((p) => (
        <p key={p.permission_id} className="composer-note dim small" role="status">
          {p.decision === "deny" ? "Deny" : "Allow"} recorded; native delivery is not confirmed.
        </p>
      ))}
      {open.map((p) => {
        const current = sameScope(scope, p);
        const usable = steer && caughtUp && current && !decide.isPending;
        return (
          <section key={p.permission_id} className="approval" role="region" aria-label="Native approval needed">
            <h2>{p.request.title}</h2>
            <pre className="work-output" tabIndex={0} aria-label="Native request details">
              {JSON.stringify(p.request.tool_input, null, 2)}
            </pre>
            {!current && <p className="dim small">A newer native session replaced this request; it cannot be decided.</p>}
            {!steer && <p className="dim small">Only the thread's starter decides native requests.</p>}
            <div className="approval-actions">
              {p.request.options.map((o) => {
                const once = o.kind === "allow_once" || o.kind === "reject_once";
                return (
                  <button
                    key={o.option_id}
                    type="button"
                    className={o.kind === "allow_once" ? "primary" : "secondary"}
                    disabled={!usable || !once}
                    title={once ? undefined : "Only once-only answers are supported"}
                    onClick={() => decide.mutate({ permission: p.permission_id, approve: o.kind === "allow_once" })}
                  >
                    {o.name}
                  </button>
                );
              })}
            </div>
          </section>
        );
      })}
    </>
  );
}

function nativeStatusText(item: NativeStatus): string {
  const cleanup = item.cleanup === "verified" ? "verified" : "uncertain";
  switch (item.phase) {
    case "attempt-ended":
      return `Native attempt ended: ${item.reason || "no reason given"}. Awaiting Hearth verification.`;
    case "interrupted":
      return `Native session interrupted: ${item.reason || "no reason given"}. Cleanup is ${cleanup}.`;
    case "stopped":
      return cleanup === "verified" ? "Native session stopped; cleanup verified." : "Native session stopped; cleanup is uncertain.";
  }
}

const NATIVE_PERMISSION_LABEL: Record<NativePermissionItem["status"], (decision?: string) => string> = {
  requested: () => "waiting for a decision",
  decided: (decision) => `${decision === "deny" ? "Deny" : "Allow"} recorded; delivery not confirmed`,
  "delivery-intended": (decision) =>
    `${decision === "deny" ? "Deny" : "Allow"} recorded; delivery intended, not confirmed`,
  invalidated: () => "no longer valid",
};

/** A call waiting for a decision takes the composer's place (T3 Code's
 * approval panel): what it would run, and Deny or Approve. */
function Approval({
  call,
  t,
  login,
  count,
  deciding,
  onApprove,
  onDeny,
}: {
  call: CallItem;
  t: Thread;
  login: string;
  count: number;
  deciding: boolean;
  onApprove: () => void;
  onDeny: () => void;
}) {
  const id = useId();
  return (
    <section className="composer approval" aria-labelledby={id}>
      <ExecutionContext t={t} login={login} />
      <div className="approval-head">
        <ShieldAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
        <span>Approval needed</span>
        {count > 1 && <span className="approval-count">1 of {count}</span>}
      </div>
      <h2 id={id}>
        Run <span className="mono">{call.tool}</span>?
      </h2>
      {call.rule && <RuleLine rule={call.rule} verb="Held" team={t.team} className="approval-rule small" />}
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
  text,
  setText,
  files,
  login,
  onSend,
  onStop,
  onMode,
  modeBusy,
}: {
  t: Thread;
  text: string;
  setText: (text: string) => void;
  files: string[];
  login: string;
  onSend: (text: string) => Promise<unknown>;
  onStop: () => void;
  onMode: (mode: ThreadMode) => void;
  modeBusy: boolean;
}) {
  const [fileQuery, setFileQuery] = useState("");
  const navigate = useNavigate();
  const [sending, setSending] = useState(false);
  const pending = useRef(false);
  const picker = useRef<HTMLDetailsElement>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  const field = useId();
  const mates = useTeammates(t.team);
  const references = [...new Set(files)].filter((path) => path.toLocaleLowerCase().includes(fileQuery.toLocaleLowerCase())).slice(0, 30);
  const addressed = /^\s*@[a-z]/.test(text);
  const busy = t.state === "running" || t.state === "waiting_approval";
  const localUsage = text.trim() === "/usage";
  const open = localUsage || acceptsMessages(t.state) || addressed;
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
    if (!open || !text.trim() || pending.current) return;
    if (localUsage) {
      navigate(`/usage?team=${encodeURIComponent(t.team)}`);
      setText("");
      return;
    }
    pending.current = true;
    setSending(true);
    try {
      await onSend(text);
      setText("");
    } catch {
      // The mutation's error is displayed by Loaded; retain the unsent draft.
    } finally {
      pending.current = false;
      setSending(false);
    }
  }
  function reference(path: string) {
    const start = box.current?.selectionStart ?? text.length;
    const end = box.current?.selectionEnd ?? start;
    // JSON preserves unusual paths; no literal backtick can end the code span
    // and turn an @ in a filename into a teammate mention.
    const token = `\`file:${JSON.stringify(path).replaceAll("`", "\\u0060")}\` `;
    const before = text.slice(0, start);
    const inserted = `${before && !/\s$/.test(before) ? " " : ""}${token}`;
    setText(`${before}${inserted}${text.slice(end)}`);
    if (picker.current) picker.current.open = false;
    requestAnimationFrame(() => { box.current?.focus(); box.current?.setSelectionRange(start + inserted.length, start + inserted.length); });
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
      aria-busy={sending}
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        void send();
      }}
    >
      <ExecutionContext t={t} login={login} />
      <label htmlFor={field} className="visually-hidden">
        Message
      </label>
      <textarea
        id={field}
        ref={box}
        rows={2}
        value={text}
        disabled={sending}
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
              disabled={sending}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => complete(h)}
            >
              @{h}
            </button>
          ))}
        </div>
      )}
      <details className="file-references" ref={picker}>
        <summary>Reference a recorded file</summary>
        <p className="small dim">Paths from this thread's latest authorized changes snapshot, not a filesystem browser. File contents are not attached; reads still use this thread's account.</p>
        <input type="search" aria-label="Filter recorded files" placeholder="Filter recorded files" value={fileQuery} maxLength={500} disabled={sending}
          onChange={(e) => setFileQuery(e.target.value)} onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === "Enter") { e.preventDefault(); if (references[0]) reference(references[0]); }
            if (e.key === "Escape" && picker.current) { e.preventDefault(); picker.current.open = false; box.current?.focus(); }
          }} />
        {references.length ? <ul>{references.map((path) => <li key={path}>
          <button type="button" className="quiet small mono" disabled={sending} onClick={() => reference(path)}>{path}</button>
        </li>)}</ul> : <p className="small dim">{files.length ? "No matching recorded files." : "No recorded files yet. Open Changes and refresh to capture a listing if you have permission."}</p>}
        {files.length > 30 && <p className="small dim">Showing up to 30 matching paths; type to narrow the list.</p>}
      </details>
      <div className="composer-foot">
        <ModeControl mode={t.mode} disabled={modeBusy} onChange={onMode} />
        <span className="composer-status" />
        {busy && (
          <button type="button" className="round stop" aria-label="Stop" title="Stop" onClick={onStop}>
            <Square size={11} strokeWidth={0} fill="currentColor" aria-hidden="true" />
          </button>
        )}
        <button type="submit" className="round send" aria-label="Send" title="Send" disabled={!open || !text.trim() || sending}>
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
  heading,
  changes,
  steer,
}: {
  id: string;
  heading: string;
  changes: RecordedChanges | null;
  steer: boolean;
}) {
  const refresh = useRefreshChanges(id);
  const s = changes?.snapshot;
  const short = (sha?: string | null) => (sha ? sha.slice(0, 7) : "");
  return (
    <section aria-labelledby={heading} className="panel-section">
      <div className="card-head">
        <h2 id={heading}>Changes</h2>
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
          <h3 className="small">Captured changes{s.base ? " since it started" : ""}</h3>
          <DiffReview key={changes.seq} snapshot={s} />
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

function Subagents({ t, onCompare }: { t: Thread; onCompare: (id: string) => void }) {
  const threads = useThreads(t.team, t.machine ?? "");
  const heading = useId();
  const children = (threads.data ?? []).filter((c) => c.parent_thread_id === t.id);
  if (children.length === 0) return null;
  return (
    <section aria-labelledby={heading} className="subagents">
      <h2 id={heading} className="small">
        Subagents
      </h2>
      <ul className="task-list">
        {children.map((c) => (
          <li key={c.id}>
            <Link to={`/threads/${encodeURIComponent(c.id)}`}>{c.title}</Link>{" "}
            <span className="tag">{THREAD_STATE[c.state].label}</span>{" "}
            <span className="dim small">{c.tokens_used.toLocaleString()} tokens</span>
            <button type="button" className="quiet small" onClick={() => onCompare(c.id)} aria-label={`Compare ${c.title}`}>Compare</button>
          </li>
        ))}
      </ul>
    </section>
  );
}

function ExecutionContext({ t, login }: { t: Thread; login: string }) {
  return <div className="composer-context" role="group" aria-label="Execution context">
    <span>Machine <code>{t.machine ?? "deleted"}</code></span>
    <span>Account <code>{login}</code></span>
    <span>Directory <code>{t.workdir}</code></span>
    <span>Provider <code>{providerLabel(t.provider ?? "builtin")}</code></span>
    <span>Model <code>{t.model}</code></span>
    <span>Mode <code>{t.mode}</code></span>
  </div>;
}

function Usage({ t }: { t: Thread }) {
  return <details className="thread-usage">
    <summary>{t.tokens_used.toLocaleString()} cumulative tokens</summary>
    <dl>
      <dt>Accounting details</dt><dd><Link to={`/usage?team=${encodeURIComponent(t.team)}`}>Open usage</Link></dd>
      <dt>Cumulative accounted tokens</dt><dd>{t.tokens_used.toLocaleString()}</dd>
      <dt>Token budget</dt><dd>{t.token_budget == null ? "No token limit" : t.token_budget.toLocaleString()}</dd>
      <dt>Budget remaining</dt><dd>{t.token_budget == null ? "Not limited" : Math.max(0, t.token_budget - t.tokens_used).toLocaleString()}</dd>
      {t.token_budget != null && t.tokens_used > t.token_budget && <>
        <dt>Over budget</dt><dd>{(t.tokens_used - t.token_budget).toLocaleString()} tokens</dd>
      </>}
    </dl>
  </details>;
}
