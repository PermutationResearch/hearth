import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import { ChevronDown, Ellipsis, Palette, Wallet } from "lucide-react";
import { BUNDLED_PROFILES, type UiProfile } from "./profile";
import { ProfileEditor, type DescribeWorkspace } from "./ProfileEditor";

/** This surface is owned by Hearth and is always outside the customizable layout. */
export function ControlStrip({ profile, onApply, onRestore, runtime, workspace, connected, pending, canStop, onStop, stopBusy = false, busy = false, onDescribeWorkspace, authoringNote, commerce }: {
  profile: UiProfile; onApply: (profile: UiProfile) => void; onRestore: () => void;
  runtime: string; workspace: string; connected: boolean; pending: number; canStop: boolean; onStop: () => void; stopBusy?: boolean; busy?: boolean; onDescribeWorkspace?: DescribeWorkspace;
  commerce?: ReactNode;
  authoringNote?: string;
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
    <label className="harness-interface"><span>Interface</span><select aria-label="Interface" value={profile.id} disabled={busy} onChange={e => {
      const next = BUNDLED_PROFILES.find(p => p.id === e.target.value); if (next) onApply(next);
    }}>{BUNDLED_PROFILES.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
      {!BUNDLED_PROFILES.some(p => p.id === profile.id) && <option value={profile.id}>{profile.name}</option>}
    </select></label>
    {pending > 0 && <span role="status" className="harness-pending">{pending} approval{pending === 1 ? "" : "s"} pending</span>}
    <div className="harness-control-actions">
      <button ref={element => { triggers.current.wallet = element; }} type="button" className="quiet harness-control-action" aria-expanded={panel === "wallet"} aria-controls={`${id}-wallet`} onClick={() => toggle("wallet")}><Wallet size={15} aria-hidden="true" />Wallet<ChevronDown size={12} aria-hidden="true" /></button>
      <button ref={element => { triggers.current.appearance = element; }} type="button" className="quiet harness-control-action" aria-label="Appearance" title="Appearance" aria-expanded={panel === "appearance"} aria-controls={`${id}-appearance`} disabled={busy} onClick={() => toggle("appearance")}><Palette size={15} aria-hidden="true" /><span className="harness-action-label">Appearance</span></button>
      <button ref={element => { triggers.current.session = element; }} type="button" className="quiet harness-control-action" aria-label="Session details" title="Session details" aria-expanded={panel === "session"} aria-controls={`${id}-session`} onClick={() => toggle("session")}><Ellipsis size={17} aria-hidden="true" /></button>
      {canStop && <button type="button" className="secondary small harness-stop" disabled={stopBusy} onClick={onStop}>Stop session</button>}
    </div>
    <section id={`${id}-wallet`} className="harness-control-panel harness-wallet-panel" hidden={panel !== "wallet"} tabIndex={-1} aria-labelledby={`${id}-wallet-title`}>
      <header><h2 id={`${id}-wallet-title`}>Wallet &amp; payments</h2><button type="button" className="quiet" aria-label="Close wallet panel" onClick={() => close(true)}>×</button></header>
      {commerce ?? <p className="small dim">Wallet spending is not configured for this session.</p>}
    </section>
    <section id={`${id}-appearance`} className="harness-control-panel harness-appearance-panel" hidden={panel !== "appearance"} tabIndex={-1} aria-labelledby={`${id}-appearance-title`}>
      <header><h2 id={`${id}-appearance-title`}>Appearance</h2><button type="button" className="quiet" aria-label="Close appearance panel" onClick={() => close(true)}>×</button></header>
      <button type="button" className="quiet harness-panel-action" disabled={busy} onClick={() => { setPanel(null); setEditing(true); }}>Customize layout</button>
      <button type="button" className="quiet harness-panel-action" disabled={busy} onClick={() => { onRestore(); close(true); }}>Restore layout</button>
    </section>
    <section id={`${id}-session`} className="harness-control-panel" hidden={panel !== "session"} tabIndex={-1} aria-labelledby={`${id}-session-title`}>
      <header><h2 id={`${id}-session-title`}>Session details</h2><button type="button" className="quiet" aria-label="Close session details" onClick={() => close(true)}>×</button></header>
      <dl className="harness-session-details"><dt>Provider</dt><dd>{runtime}</dd><dt>Workspace</dt><dd>{workspace}</dd><dt>Connection</dt><dd>{connected ? "Connected" : "Reconnecting"}</dd></dl>
    </section>
    {editing && <ProfileEditor open onClose={() => setEditing(false)} profile={profile} onApply={onApply} onDescribeWorkspace={onDescribeWorkspace} authoringNote={authoringNote} />}
  </div>;
}
