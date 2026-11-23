import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import { Ellipsis, Palette, Square, Wallet } from "lucide-react";
import { BUNDLED_PROFILES, type UiProfile } from "./profile";
import { ProfileEditor, type DescribeWorkspace } from "./ProfileEditor";

/** This surface is owned by Hearth and is always outside the customizable
 * layout. It sits at the end of the thread's header: what needs attention now
 * (pending approvals, Stop) stays in view, and what is chosen once per session
 * (interface, layout, fleet work, details) waits behind Appearance and the
 * session menu. */
export function ControlStrip({ profile, onApply, onRestore, runtime, workspace, connected, pending, canStop, onStop, stopBusy = false, busy = false, onDescribeWorkspace, authoringNote, commerce, details, appearanceNote, fleetOpen, onFleet, menu = [] }: {
  profile: UiProfile; onApply: (profile: UiProfile) => void; onRestore: () => void;
  runtime: string; workspace: string; connected: boolean; pending: number; canStop: boolean; onStop: () => void; stopBusy?: boolean; busy?: boolean; onDescribeWorkspace?: DescribeWorkspace;
  commerce?: ReactNode;
  authoringNote?: string;
  /** More facts for the session menu, after provider, workspace and connection. */
  details?: ReactNode;
  /** Said in the Appearance panel, e.g. that the layout is kept in this browser only. */
  appearanceNote?: string;
  /** Whether the thread's fleet work is shown, and how to toggle it; no toggle without it. */
  fleetOpen?: boolean; onFleet?: () => void;
  /** The header's own buttons, offered in the session menu on a phone, where
   * only pending approvals, the menu and Stop stay in the header. */
  menu?: { label: string; onSelect: () => void }[];
}) {
  const [editing, setEditing] = useState(false);
  const [panel, setPanel] = useState<"wallet" | "appearance" | "session" | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const triggers = useRef<Partial<Record<"wallet" | "appearance" | "session", HTMLButtonElement | null>>>({});
  const id = useId();
  function close(returnFocus = false) {
    if (returnFocus && panel) triggers.current[panel]?.focus();
    setPanel(null);
  }
  useEffect(() => {
    if (!panel) return;
    document.getElementById(`${id}-${panel}`)?.focus();
    const outside = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element) || root.current?.contains(target)) return;
      // Wallet SDK prompts live outside this panel; their own focus and close
      // handling must remain in control while a request is being reviewed.
      if (document.querySelector("dialog[open]") || target.closest('[role="dialog"]')) return;
      setPanel(null);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || document.querySelector("dialog[open]")) return;
      if (document.activeElement?.closest('[role="dialog"]')) return;
      event.preventDefault();
      triggers.current[panel]?.focus();
      setPanel(null);
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    return () => { document.removeEventListener("pointerdown", outside); document.removeEventListener("keydown", escape); };
  }, [panel, id]);
  const toggle = (next: "wallet" | "appearance" | "session") => setPanel(current => current === next ? null : next);
  return <div ref={root} className="harness-control-strip" role="region" aria-label="Hearth session controls">
    {pending > 0 && <span role="status" className="harness-pending">{pending} approval{pending === 1 ? "" : "s"} pending</span>}
    <button ref={element => { triggers.current.wallet = element; }} type="button" className="icon-button harness-control-action wide-only" aria-label="Wallet" title="Wallet" aria-expanded={panel === "wallet"} aria-controls={`${id}-wallet`} onClick={() => toggle("wallet")}><Wallet size={16} aria-hidden="true" /></button>
    <button ref={element => { triggers.current.appearance = element; }} type="button" className="icon-button harness-control-action wide-only" aria-label="Appearance" title="Appearance" aria-expanded={panel === "appearance"} aria-controls={`${id}-appearance`} onClick={() => toggle("appearance")}><Palette size={16} aria-hidden="true" /></button>
    <button ref={element => { triggers.current.session = element; }} type="button" className="icon-button harness-control-action" aria-label="Session details" title="Session details" aria-expanded={panel === "session"} aria-controls={`${id}-session`} onClick={() => toggle("session")}><Ellipsis size={16} aria-hidden="true" /></button>
    {canStop && <button type="button" className="secondary small harness-stop" aria-label="Stop session" title="Stop session" disabled={stopBusy} onClick={onStop}><Square size={10} fill="currentColor" aria-hidden="true" /><span className="harness-stop-label">Stop</span></button>}
    <section id={`${id}-wallet`} className="harness-control-panel harness-wallet-panel" hidden={panel !== "wallet"} tabIndex={-1} aria-labelledby={`${id}-wallet-title`}>
      <header><h2 id={`${id}-wallet-title`}>Wallet &amp; payments</h2><button type="button" className="quiet" aria-label="Close wallet panel" onClick={() => close(true)}>×</button></header>
      {commerce ?? <p className="small dim">Wallet spending is not configured for this session.</p>}
    </section>
    <section id={`${id}-appearance`} className="harness-control-panel harness-appearance-panel" hidden={panel !== "appearance"} tabIndex={-1} aria-labelledby={`${id}-appearance-title`}>
      <header><h2 id={`${id}-appearance-title`}>Appearance</h2><button type="button" className="quiet" aria-label="Close appearance panel" onClick={() => close(true)}>×</button></header>
      <label className="harness-interface"><span>Interface</span><select aria-label="Interface" value={profile.id} disabled={busy} onChange={e => {
        const next = BUNDLED_PROFILES.find(p => p.id === e.target.value); if (next) onApply(next);
      }}>{BUNDLED_PROFILES.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        {!BUNDLED_PROFILES.some(p => p.id === profile.id) && <option value={profile.id}>{profile.name}</option>}
      </select></label>
      <button type="button" className="quiet harness-panel-action" disabled={busy} onClick={() => { setPanel(null); setEditing(true); }}>Customize layout</button>
      <button type="button" className="quiet harness-panel-action" disabled={busy} onClick={() => { onRestore(); close(true); }}>Restore layout</button>
      {appearanceNote && <p className="small dim harness-panel-note">{appearanceNote}</p>}
    </section>
    <section id={`${id}-session`} className="harness-control-panel" hidden={panel !== "session"} tabIndex={-1} aria-labelledby={`${id}-session-title`}>
      <header><h2 id={`${id}-session-title`}>Session details</h2><button type="button" className="quiet" aria-label="Close session details" onClick={() => close(true)}>×</button></header>
      {menu.map(item => <button key={item.label} type="button" className="quiet harness-panel-action narrow-only" onClick={() => { setPanel(null); item.onSelect(); }}>{item.label}…</button>)}
      <button type="button" className="quiet harness-panel-action narrow-only" onClick={() => toggle("wallet")}>Wallet &amp; payments…</button>
      <button type="button" className="quiet harness-panel-action narrow-only" onClick={() => toggle("appearance")}>Appearance…</button>
      <dl className="harness-session-details"><dt>Provider</dt><dd>{runtime}</dd><dt>Workspace</dt><dd>{workspace}</dd><dt>Connection</dt><dd>{connected ? "Connected" : "Reconnecting"}</dd>{details}</dl>
      {onFleet && <button type="button" className="quiet harness-panel-action" aria-pressed={!!fleetOpen} onClick={() => { onFleet(); close(true); }}>{fleetOpen ? "Hide mission and fleet work" : "Show mission and fleet work"}</button>}
    </section>
    {editing && <ProfileEditor open onClose={() => setEditing(false)} profile={profile} onApply={onApply} onDescribeWorkspace={onDescribeWorkspace} authoringNote={authoringNote} />}
  </div>;
}
