import { useQueryClient } from "@tanstack/react-query";
import { api } from "../api";
import { jumpToSourceEvent } from "../eventJump";
import {
  ArrowDown,
  ArrowUpRight,
  Bot,
  Columns2,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleCheck,
  FileDiff,
  Globe,
  Image,
  ListChecks,
  Monitor,
  PanelRight,
  RotateCcw,
  Search,
  ShieldAlert,
  SquareTerminal,
  X,
} from "lucide-react";
import {
  type RefObject,
  type ComponentProps,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { AgentText } from "../components/AgentText";
import { ConversationFind } from "../components/ConversationFind";
import { DiffReview } from "../components/DiffReview";
import { ReviewWorkbench } from "../components/ReviewFeedback";
import { ProjectSpecs } from "../components/ProjectSpecs";
import { appendReviewContext } from "../workbench";
import { FleetPanel } from "../components/FleetPanel";
import { ContextUsage, ThreadProgress } from "../components/ThreadTelemetry";
import { providerLabel } from "../components/ProviderField";
import { ErrorNote } from "../components/ErrorNote";
import { useMedia, useOverlay } from "../components/useOverlay";
import { PixelSpinner, STROKE, StatusGlyph, ToolIcon } from "../components/Glyphs";
import { HtmlRenderFrame } from "../components/HtmlRenderFrame";
import { CopyButton } from "../components/CopyButton";
import { type PanelTab, type PanelTabSpec, WorkspacePanel } from "../harness/WorkspacePanel";
import { DesktopView } from "../desktop/DesktopView";
import { Chip, chipTone, WaitsOnYou } from "../session/chips";
import { StatusBar } from "../session/StatusBar";
import { progressFrom } from "../telemetry";
import { QuestionCard } from "../components/QuestionCard";
import { RuleLine } from "../components/RuleLine";
import { useWorkspace } from "../components/Shell";
import { statusEntries } from "../diff";
import { questionsFrom } from "../questions";
import { ago, compactTokens, fromNow } from "../format";
import {
  keys,
  useMe,
  useNativePermissionDecision,
  useNativePermissions,
  useRefreshChanges,
  useThread,
  useThreads,
} from "../queries";
import {
  type CommandState,
  type Item,
  type NativePermissionItem,
  type NativeScope,
  type NativeStatus,
  type RecordedChanges,
  type Shown,
  THREAD_STATE,
  approvalQuestion,
  callDetail,
  callKind,
  callRow,
  fold,
  itemKey,
  laterPassed,
  nativeScope,
  workSummary,
} from "../threads";
import type { NativePermission, Thread } from "../types";
import { useHarnessSession } from "../harness/useHarnessSession";
import { useUiProfile } from "../harness/useUiProfile";
import { ControlStrip } from "../harness/ControlStrip";
import { PurchaseControls } from "../payments/PurchaseControls";
import { HarnessLayout } from "../harness/layout";
import { hasSlot } from "../harness/profile";
import { useProfileAuthoring } from "../harness/useProfileAuthoring";
import { Composer } from "../harness/Composer";
import { ExecutionContext } from "../harness/ExecutionContext";
import "../harness/styles.css";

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
  const measureTitle = (button: HTMLButtonElement) => {
    const frame = button.querySelector<HTMLElement>(".thread-tab-title");
    const text = frame?.querySelector<HTMLElement>(".thread-tab-title-text");
    if (!frame || !text) return;
    const overflow = Math.max(0, text.offsetWidth - frame.clientWidth);
    frame.style.setProperty("--title-overflow", `${overflow}px`);
    frame.toggleAttribute("data-scroll", overflow > 1);
  };
  return (
    <div className="thread-workspace" data-phone-pane={compare && showSide ? "side" : "main"}>
      <nav className="thread-tabs" aria-label="Open threads">
        <div className="thread-tab-list">
        {tabs.map((tab) => <div key={tab.id} className="thread-tab" data-active={tab.id === id || undefined}>
          <button type="button" className="quiet small" aria-current={tab.id === id ? "page" : undefined} onMouseEnter={e => measureTitle(e.currentTarget)} onFocus={e => measureTitle(e.currentTarget)} onClick={() => choose(tab.id)}>
            <span className="thread-tab-title"><span className="thread-tab-title-text">{tab.title}{tab.id === compare && <span className="dim"> · side view</span>}</span></span>
          </button>
          <button type="button" className="icon-button" aria-label={`Close ${tab.title}`} onClick={() => close(tab.id)}>
            <X size={13} strokeWidth={STROKE} aria-hidden="true" />
          </button>
        </div>)}
        </div>
        {tabs.length > 1 && <label className="compare-picker small" data-active={!!compare || undefined} title={compare ? `Comparing with ${tabs.find(t => t.id === compare)?.title ?? "thread"}` : "Compare with another thread"}>
          <Columns2 size={14} strokeWidth={STROKE} aria-hidden="true" />
          <span aria-hidden="true">{compare ? "Comparing" : "Compare"}</span>
          <ChevronDown size={12} strokeWidth={STROKE} aria-hidden="true" />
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
          onDraft={(text) => setDrafts((old) => new Map(old).set(key, text))}
          onReviewContext={text => setDrafts(old => new Map(old).set(key, appendReviewContext(old.get(key) ?? "", text)))} />)}
      </div>
    </div>
  );
}

interface PaneProps {
  secondary: boolean;
  draft: string;
  onDraft: (text: string) => void;
  onReviewContext: (text: string) => void;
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

function Loaded({ t, secondary, draft, onDraft, onCompare, onReviewContext }: { t: Thread } & PaneProps) {
  const { setTeam } = useWorkspace();
  useEffect(() => { if (!secondary) setTeam(t.team); }, [t.team, setTeam, secondary]);
  const { me, edit, steer, live, connected, historyError, actions, newest, all, waiting, changes } = useHarnessSession(t);
  const presentation = useUiProfile(me.data?.user.id ?? "signed-out");
  const { profile } = presentation;
  const panelArtifacts = profile.renderers.artifact === "panel" && hasSlot(profile.layout, "artifacts");
  const describeWorkspace = useProfileAuthoring({ thread: t.id, person: me.data?.user.id ?? "", events: live.events,
    enabled: steer && t.state === "idle" && connected && newest >= t.last_seq && !t.requires_verify_review && !t.requires_workspace_migration,
    send: text => actions.send.mutateAsync(text) });
  const [finding, setFinding] = useState(false);
  const [fleetOpen, setFleetOpen] = useState(false);
  const [query, setQuery] = useState("");
  const items = useMemo(() => query.trim() || profile.renderers.tool === "expanded" ? all : fold(all), [all, query, profile.renderers.tool]);
  const { hash } = useLocation();
  const sourceJump = useRef("");
  const [params, setParams] = useSearchParams();
  const reviewControls: Omit<ComponentProps<typeof ReviewWorkbench>, "changes"> = {
    thread: t, observedSeq: newest,
    canEdit: edit && !t.requires_workspace_migration && !t.requires_verify_review,
    canCompose: steer && !t.requires_workspace_migration && !t.requires_verify_review,
    personId: me.data?.user.id, onFeedback: onReviewContext, initialOpen: params.get("review") === "1",
  };
  const panelKey = secondary ? "compareChanges" : "changes";
  // `changes=1`, from links made before the side panel had tabs, opens Files.
  const [defaultPanel, setDefaultPanel] = useState<PanelTab | null>(() =>
    !secondary && typeof window.matchMedia === "function" && window.matchMedia("(min-width: 1280px)").matches ? "tasks" : null);
  const panelTab = tabFromParam(params.get(panelKey)) ?? (params.has(panelKey) || !window.matchMedia?.("(min-width: 1280px)").matches ? null : defaultPanel);
  const panel = panelTab !== null;
  const lastTab = useRef<PanelTab>("files");
  if (panelTab) lastTab.current = panelTab;
  const panelId = useId();
  const changesHeading = useId();
  const findButton = useRef<HTMLButtonElement>(null);
  const showPanel = useCallback((open: boolean | PanelTab) => {
    setDefaultPanel(null);
    setParams(
      (q) => {
        const tab = open === true ? lastTab.current : open;
        if (tab) q.set(panelKey, tab === "files" ? "1" : tab);
        else q.delete(panelKey);
        return q;
      },
      { replace: true },
    );
  }, [panelKey, setParams]);
  // Below 1024px the panel covers the thread: modal while open (A20).
  const sheet = useRef<HTMLElement>(null);
  const chatMain = useRef<HTMLDivElement>(null);
  const covers = useMedia("(max-width: 1023px)");
  useOverlay(panel && covers, sheet, chatMain, () => showPanel(false));
  const list = useRef<HTMLOListElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const { atEnd, toEnd } = useFollow(scroll, list, `${items.length}:${live.streaming.length}`, !!query.trim());
  useEffect(() => {
    const key = `${t.id}:${hash}`;
    if (!secondary && sourceJump.current !== key && jumpToSourceEvent(list.current, hash)) {
      sourceJump.current = key;
    }
  }, [all, hash, secondary, t.id]);
  const s = THREAD_STATE[t.state];
  const running = t.state === "running";
  const liveCall = all.some((i) => i.kind === "call" && (i.status === "running" || i.status === "approved"));
  const failed = [actions.approve, actions.deny, actions.answer, actions.cancel, actions.mode, actions.send].find((a) => a.error);
  // A question the agent asked (the `ask` tool) is answered, not approved.
  const questions = waiting[0]?.tool === "ask" ? questionsFrom(waiting[0].args) : null;
  const files = changes?.snapshot.repo ? (changes.snapshot.status ?? []).length : 0;
  const renders = all.filter((item): item is Extract<Item, { kind: "render" }> => item.kind === "render");
  const machineThreads = useThreads(t.team, t.machine ?? "");
  // Subagents waiting on the person count with this thread's own approvals.
  const waitingChildren = (machineThreads.data ?? []).filter((c) => c.parent_thread_id === t.id && c.state === "waiting_approval").length;
  const hasProgress = useMemo(() => { const r = progressFrom(live.events); return !!(r.progress || r.error); }, [live.events]);

  return (
    <div className={panel ? "chat with-panel harness-chat" : "chat harness-chat"} data-interface={profile.id} data-palette={profile.appearance.palette} data-density={profile.appearance.density} data-messages={profile.renderers.messages} data-tools={profile.renderers.tool} style={{ "--reply-width": `${profile.appearance.replyWidth}px` } as React.CSSProperties} onKeyDownCapture={(e) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "f") {
        e.preventDefault(); setFinding(true);
      }
    }}>
      <div ref={chatMain} className="chat-main">
        <header className="chat-head">
          <div className="chat-title">
            <h1 title={t.title}>{t.title}</h1>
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
              <span title={`${t.tokens_used.toLocaleString()} tokens accounted to this thread`}>
                {compactTokens(t.tokens_used)}
                {t.token_budget != null && ` of ${compactTokens(t.token_budget)}`} tokens
              </span>
              {!connected && <span>reconnecting…</span>}
            </div>
          </div>
          <div className="head-actions">
            <button ref={findButton} type="button" className="icon-button wide-only" aria-label="Find in conversation" title="Find in conversation" aria-expanded={finding} onClick={() => {
              if (finding) setQuery("");
              setFinding((old) => !old);
            }}>
              <Search size={16} strokeWidth={STROKE} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="icon-button wide-only"
              aria-label="Side panel"
              title="Side panel"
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
            <ControlStrip profile={profile} onApply={next => void presentation.apply(next)} onRestore={() => void presentation.restore()}
              commerce={<PurchaseControls person={me.data?.user.id ?? "signed-out"} thread={t.id} canPurchase={steer && t.started_by === me.data?.user.id} />}
              runtime={`${providerLabel(t.provider ?? "builtin")} · ${t.model ?? "configured model"}`}
              workspace={`${t.machine ?? "deleted machine"} · ${t.workdir}`} connected={connected} pending={waiting.length}
              details={<>
                <Usage t={t} />
                {t.verify && <><dt>Checked with</dt><dd className="mono">{t.verify}</dd></>}
                <dt>Context</dt><dd><ContextUsage events={live.events} connected={connected} threadState={t.state} /></dd>
              </>}
              menu={[
                { label: "Find in conversation", onSelect: () => setFinding(true) },
                { label: files > 0 ? `Side panel (${files})` : "Side panel", onSelect: () => showPanel(!panel) },
              ]}
              appearanceNote={presentation.storage === "local" ? "Appearance is local to this browser. Server profile storage is unavailable." : undefined}
              fleetOpen={fleetOpen} onFleet={() => setFleetOpen(!fleetOpen)}
              onDescribeWorkspace={describeWorkspace} authoringNote="To create a layout from a description, use an idle, synchronized thread you can steer. You can still edit or import profile JSON."
              canStop={edit && (running || t.state === "waiting_approval")} onStop={() => actions.cancel.mutate()} stopBusy={actions.cancel.isPending} busy={presentation.saving || presentation.storage === "loading"} />
          </div>
        </header>
        {presentation.error && <p role="alert" className="harness-notice">{presentation.error}</p>}
        {fleetOpen && <section aria-label="Fleet controls"><FleetPanel threadId={t.id} canEdit={steer} /></section>}
        <div className="harness-approval-dock" role="region" aria-label="Thread approvals">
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
          ) : null}
        </div>
        <HarnessLayout profile={profile} slots={{
          conversation: <div className="harness-conversation-body">        {finding && <ConversationFind items={all} streaming={live.streaming} list={list}
          complete={connected && newest >= t.last_seq} error={historyError} query={query} onQuery={setQuery}
          onClose={() => { setFinding(false); setQuery(""); findButton.current?.focus(); }} />}

        {panelTab !== "tasks" && <ThreadProgress events={live.events} connected={connected && newest >= t.last_seq} error={historyError} />}
        <div className="timeline" ref={scroll} tabIndex={0} role="region" aria-label="Conversation history">
          <Intro t={t} />
          {failed?.error && <ErrorNote error={failed.error} what="that change" />}
          <ol className="journal" aria-label="Thread" ref={list}>
            {items.map((item) => item.kind === "render" && panelArtifacts ? (
              <li key={`render-${item.seq}`} className="dim small">{item.title} · available in the Artifacts panel</li>
            ) : (
              <ShownItem
                key={`${item.kind}-${item.seq}-${item.kind === "call" ? item.id : ""}`}
                item={item}
                steer={steer}
                team={t.team}
                onChanges={() => showPanel("files")}
                all={all}
                revertThread={steer && t.provider === "builtin" && t.state === "idle" && !t.requires_verify_review && !t.requires_workspace_migration ? t.id : undefined}
              />
            ))}
            {live.streaming && (
              <li className="j-agent streaming" aria-live="polite" data-search-key="streaming">
                <div className="agent-identity"><span className="agent-identity-mark" aria-hidden="true">H</span><span>Hearth</span></div>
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
        </div>
</div>,
          composer: <div className="composer-dock">
          {!atEnd && <button type="button" className="to-end" onClick={toEnd}><ArrowDown size={14} strokeWidth={STROKE} aria-hidden="true" />Scroll to end</button>}
          {!t.requires_verify_review && !t.requires_workspace_migration && steer && waiting.length === 0 && (            <Composer
              t={t}
              text={draft}
              setText={onDraft}
              files={changes?.snapshot.repo ? statusEntries(changes.snapshot.status ?? []).map((f) => f.path) : []}
              login={me.data?.login ?? "Account not reported"}
              onSend={(text) => actions.send.mutateAsync(text)}
              onCommand={(command) => actions.command.mutateAsync(command)}
              onStop={() => actions.cancel.mutate()}
              onMode={(mode) => actions.mode.mutate(mode)}
              modeBusy={actions.mode.isPending}
            />
)}
          <StatusBar t={t} events={live.events} waiting={waiting.length + waitingChildren} connected={connected} />
        </div>,
          changes: <Changes id={t.id} heading={`${changesHeading}-workspace`} changes={changes} steer={edit && !t.requires_workspace_migration && !t.requires_verify_review} workspace={reviewControls} />,
          artifacts: profile.renderers.artifact === "panel" ? <>{all.filter((item): item is Extract<Item, {kind: "render"}> => item.kind === "render").map(item => <HtmlRenderFrame key={item.id} id={item.id} title={item.title} height={item.height} isStatic={item.static} sizes={item.sizes} />)}{!all.some(item => item.kind === "render") && <p className="dim small">No recorded artifacts. Generated content remains available in the conversation.</p>}</> : <p className="dim small">This profile shows artifacts inline. Choose panel rendering to move them here.</p>,
          usage: <><Usage t={t} /><ContextUsage events={live.events} connected={connected} threadState={t.state} /></>,
          "tool-details": <ol className="journal">{all.filter(item => item.kind === "call" || item.kind === "native-tool").map(item => <ShownItem key={`${item.kind}-${item.seq}`} item={item} steer={steer} team={t.team} onChanges={() => showPanel("files")} />)}</ol>,
        }} />
      </div>

      <WorkspacePanel id={panelId} sheet={sheet} covers={covers} open={panelTab} onOpen={(tab) => showPanel(tab ?? false)} tabs={[
        ...(t.configuration?.tools?.includes("desktop_look")
          ? [{ id: "desktop", label: "Desktop", icon: Monitor, content: <DesktopView thread={t.id} /> } satisfies PanelTabSpec]
          : []),
        { id: "files", label: "Files", icon: FileDiff, count: files || undefined,
          content: <Changes id={t.id} heading={changesHeading} changes={changes} steer={edit && !t.requires_workspace_migration && !t.requires_verify_review} workspace={reviewControls} /> },
        { id: "agents", label: "Agents", icon: Bot, count: waitingChildren || undefined,
          content: t.machine ? <Subagents t={t} onCompare={onCompare} /> : <p className="dim small">The machine was deleted, so there are no agents to show.</p> },
        { id: "tasks", label: "Tasks", icon: ListChecks,
          content: <><h2 className="task-panel-title">Task graph</h2>{hasProgress
            ? <ThreadProgress events={live.events} connected={connected && newest >= t.last_seq} error={historyError} />
            : <p className="task-panel-empty">No tasks reported in this thread yet.</p>}</> },
        { id: "artifacts", label: "Artifacts", icon: Image, count: renders.length || undefined,
          content: renders.length ? renders.map(item => <HtmlRenderFrame key={item.id} id={item.id} title={item.title} height={item.height} isStatic={item.static} sizes={item.sizes} />)
            : <p className="dim small">No pages or drawings yet. What the agent shows appears here and in the conversation.</p> },
      ] satisfies PanelTabSpec[]} />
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

type ItemProps = { steer: boolean; team: string; onChanges: () => void; all?: Item[]; revertThread?: string };

/** Finished tool calls fold into one work summary (Zeron's "Ran 2
 * commands · Edited 1 file"); opened, each is a row. The rest show as they
 * are. */
function ShownItem({ item, all, ...rest }: { item: Shown } & ItemProps) {
  if (item.kind !== "calls") return <JournalItem item={item} {...rest} />;
  return (
    <li className="j-work">
      <details>
        <summary>
          <ChevronRight className="chevron" size={14} strokeWidth={STROKE} aria-hidden="true" />
          {workSummary(item.calls, all ? laterPassed(item.calls, all) : 0)}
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

const COMMAND_STATE: Record<CommandState, string> = {
  asked: "Waiting for the machine",
  running: "Running",
  ended: "Ran",
  cancelled: "Cancelled",
  uncertain: "Outcome unknown",
  not_run: "Did not run",
  failed: "Failed",
};

/** A port the agent opened to the machine's viewers: a link while it is
 * open and when it closes, then that it ended. */
function PreviewRow({ item }: { item: Extract<Item, { kind: "preview" }> }) {
  const ended = item.revoked || item.expiresAt * 1000 <= Date.now();
  return (
    <li className={`j-note${ended ? " dim" : ""}`} data-search-key={itemKey(item)}>
      <Globe size={15} strokeWidth={STROKE} aria-hidden="true" />
      <span>
        {ended ? (
          <>The preview of port {item.port} ended: {item.revoked ? "it was revoked" : "it expired"}.</>
        ) : (
          <>
            <a href={item.url} target="_blank" rel="noopener noreferrer" title={item.url} className="preview-open">
              Open preview <ArrowUpRight size={12} strokeWidth={STROKE} aria-hidden="true" />
            </a>
            {` · port ${item.port} · closes ${fromNow(item.expiresAt)}`}
          </>
        )}
      </span>
    </li>
  );
}

/** A command the person ran themselves: theirs, never one of the agent's calls. */
function CommandRow({ item }: { item: Extract<Item, { kind: "command" }> }) {
  const exit = /^exit (\d+)\n/.exec(item.output)?.[1];
  const bad = item.state === "uncertain" || item.state === "failed" || item.state === "not_run" || (exit !== undefined && exit !== "0");
  return (
    <li className={`j-note j-command${bad ? " error" : ""}`} data-search-key={itemKey(item)}>
      <SquareTerminal size={15} strokeWidth={STROKE} aria-hidden="true" />
      <span>
        You ran <span className="mono">{item.command}</span> · {COMMAND_STATE[item.state]}
        {exit !== undefined && item.state === "ended" ? ` (exit ${exit})` : ""}
        {item.output && (
          <details>
            <summary>Output</summary>
            <pre className="work-output" tabIndex={0} aria-label="Output of your command">
              {item.output}
            </pre>
          </details>
        )}
      </span>
    </li>
  );
}

function RevertMessage({ thread, seq, text }: { thread: string; seq: number; text: string }) {
  const navigate = useNavigate();
  const [editing, setEditing] = useState(false);
  const [message, setMessage] = useState(text);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  async function submit() {
    if (busy || !message.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const next = await api.post<Thread>(`/api/v1/threads/${encodeURIComponent(thread)}/revert`, { before_seq: seq, message });
      navigate(`/threads/${encodeURIComponent(next.id)}`);
    } catch (e) {
      setError(e);
      setBusy(false);
    }
  }
  if (!editing) return <button type="button" className="icon-button small" aria-label="Revert" title="Revert this message" onClick={() => setEditing(true)}><RotateCcw size={15} strokeWidth={STROKE} aria-hidden="true" /></button>;
  return <span className="revert-editor">
    <label>Revert and edit this message<textarea value={message} onChange={e => setMessage(e.target.value)} rows={4} /></label>
    <span className="small">A new thread starts here. This thread stays unchanged.</span>
    {error != null && <ErrorNote error={error} what="reverting this message" />}
    <button type="button" className="secondary" disabled={busy} onClick={() => setEditing(false)}>Cancel</button>
    <button type="button" disabled={busy || !message.trim()} onClick={() => void submit()}>{busy ? "Starting…" : "Start new thread"}</button>
  </span>;
}

function JournalItem({ item, steer, team, onChanges, revertThread }: { item: Item } & ItemProps) {
  switch (item.kind) {
    case "user":
      return (
        <li className="j-user" data-search-key={itemKey(item)}>
          <div className="j-user-bubble">
            {item.to && item.to.length > 0 && (
              <span className="j-to small">To {item.to.map((h) => `@${h}`).join(", ")} · </span>
            )}
            {item.text}
          </div>
          <div className="j-actions">
            <CopyButton text={item.text} label="Copy this message" />
            {revertThread && !item.to && <RevertMessage thread={revertThread} seq={item.seq} text={item.text} />}
          </div>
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
          <div className="agent-identity"><span className="agent-identity-mark" aria-hidden="true">H</span><span>Hearth</span></div>
          <AgentText text={item.text} />
          <div className="j-actions">
            <CopyButton text={item.text} label="Copy this reply" />
          </div>
        </li>
      );
    case "call":
      return <CallRow item={item} steer={steer} team={team} />;
    case "render":
      return (
        <li className="j-render">
          <HtmlRenderFrame id={item.id} title={item.title} height={item.height} isStatic={item.static} sizes={item.sizes} />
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
    case "command":
      return <CommandRow item={item} />;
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
    case "preview":
      return <PreviewRow item={item} />;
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
            {item.statusTruncated && "At least "}{item.files} uncommitted {item.files === 1 ? "file" : "files"}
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
 * approval panel). It asks in words what the call would do and where, says
 * when it reaches outside the machine, shows exactly what it would run, and
 * keeps the execution context behind Details. On a phone it starts as one
 * line that opens on tap, so the conversation stays in view. */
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
  const narrow = useMedia("(max-width: 640px)");
  const [open, setOpen] = useState(false);
  const question = approvalQuestion(call.tool, t.machine);
  if (narrow && !open) {
    return (
      <section className="composer approval approval-folded" aria-labelledby={id}>
        <button type="button" className="approval-unfold" aria-expanded={false} onClick={() => setOpen(true)}>
          <ShieldAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
          <span id={id}>{question}</span>
          {count > 1 && <span className="approval-count">1 of {count}</span>}
          <span className="approval-review">Review</span>
        </button>
      </section>
    );
  }
  return (
    <section className="composer approval" aria-labelledby={id}>
      <div className="approval-head">
        <ShieldAlert size={15} strokeWidth={STROKE} aria-hidden="true" />
        <span>Approval needed</span>
        {count > 1 && <span className="approval-count">1 of {count}</span>}
        {narrow && (
          <button type="button" className="quiet small approval-fold" aria-expanded onClick={() => setOpen(false)}>
            Hide
          </button>
        )}
      </div>
      <h2 id={id}>{question}</h2>
      {call.reach === "outside" && (
        <p className="approval-reach small">
          This reaches outside {t.machine ?? "the machine"}; restoring a checkpoint would not undo it.
        </p>
      )}
      {call.rule && <RuleLine rule={call.rule} verb="Held" team={t.team} className="approval-rule small" />}
      <pre className="approval-detail" tabIndex={0} aria-label="What it would run">
        {callDetail(call.tool, call.args)}
      </pre>
      <details className="approval-context">
        <summary>Details</summary>
        <p className="small dim">
          Tool <code>{call.tool}</code>
        </p>
        <ExecutionContext t={t} login={login} />
      </details>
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

/** What the thread changed, from its latest snapshot. Editors can take a
 * fresh one; it reaches every open page through the journal. */
function Changes({
  id,
  heading,
  changes,
  steer,
  workspace,
}: {
  id: string;
  heading: string;
  changes: RecordedChanges | null;
  steer: boolean;
  workspace?: Omit<ComponentProps<typeof ReviewWorkbench>, "changes">;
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
              {(s.commits_truncated ?? (s.commits?.length === 50)) && <p className="dim small">Showing the first 50 commits; additional commits may be omitted.</p>}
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
          {(s.status_truncated ?? (s.status?.length === 500)) && <p className="dim small">Showing the first 500 status entries; additional entries may be omitted.</p>}
          {workspace ? <ReviewWorkbench {...workspace} changes={changes} /> : <DiffReview key={changes.seq} snapshot={s} />}
        </>
      )}
      {workspace && <ProjectSpecs threadId={id} observedSeq={workspace.observedSeq} canRefresh={steer} />}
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
  if (children.length === 0) return <p className="dim small">No subagents yet. The agent starts them for work it splits off.</p>;
  return (
    <section aria-labelledby={heading} className="subagents">
      <h2 id={heading} className="small">
        Subagents
      </h2>
      <ul className="agent-rows">
        {children.map((c) => (
          <li key={c.id} className="agent-row">
            <StatusGlyph state={c.state} />
            <div className="agent-main">
              <Link to={`/threads/${encodeURIComponent(c.id)}`} className="agent-title">
                <Chip tone={chipTone(c.id)}>{c.title}</Chip>
              </Link>
              <div className="agent-meta">
                {c.state === "waiting_approval" ? <WaitsOnYou /> : <span>{THREAD_STATE[c.state].label}</span>}
                <span>{compactTokens(c.tokens_used)} tokens</span>
              </div>
            </div>
            <button type="button" className="quiet small" onClick={() => onCompare(c.id)} aria-label={`Compare ${c.title}`}>Compare</button>
          </li>
        ))}
      </ul>
    </section>
  );
}


/** The thread's accounted tokens and budget, for the session menu. */
function Usage({ t }: { t: Thread }) {
  return <>
    <dt>Tokens</dt><dd>{t.tokens_used.toLocaleString()} accounted · <Link to={`/usage?team=${encodeURIComponent(t.team)}`}>Open usage</Link></dd>
    <dt>Token budget</dt><dd>{t.token_budget == null ? "No token limit" : `${t.token_budget.toLocaleString()}, ${Math.max(0, t.token_budget - t.tokens_used).toLocaleString()} left`}</dd>
    {t.token_budget != null && t.tokens_used > t.token_budget && <>
      <dt>Over budget</dt><dd>{(t.tokens_used - t.token_budget).toLocaleString()} tokens</dd>
    </>}
  </>;
}

const PANEL_TABS: readonly PanelTab[] = ["desktop", "files", "agents", "tasks", "artifacts"];

/** The side panel's tab from the URL: `1` (or `files`) is Files. */
function tabFromParam(value: string | null): PanelTab | null {
  if (value === "1") return "files";
  return PANEL_TABS.find((t) => t === value) ?? null;
}
