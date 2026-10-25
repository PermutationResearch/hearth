import { type ReactNode, useState } from "react";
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
  return <div className="harness-control-strip" role="region" aria-label="Hearth session controls">
    <label>Interface <select aria-label="Interface" value={profile.id} disabled={busy} onChange={e => {
      const next = BUNDLED_PROFILES.find(p => p.id === e.target.value); if (next) onApply(next);
    }}>{BUNDLED_PROFILES.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
      {!BUNDLED_PROFILES.some(p => p.id === profile.id) && <option value={profile.id}>{profile.name}</option>}
    </select></label>
    <span className="small" title="Interface selection does not change the provider">{runtime}</span>
    <span className="small mono">{workspace}</span>
    <span role="status" className="small dim">{connected ? "Connected" : "Reconnecting"}{pending ? ` · ${pending} approval${pending === 1 ? "" : "s"} pending` : ""}</span>
    {commerce ?? <span className="small dim" title="Wallet spending is not configured for this session">Spending unavailable</span>}
    <button type="button" className="quiet small" disabled={busy} onClick={() => setEditing(true)}>Appearance</button>
    <button type="button" className="quiet small" disabled={busy} onClick={onRestore}>Restore layout</button>
    {canStop && <button type="button" className="secondary small" disabled={stopBusy} onClick={onStop}>Stop session</button>}
    {editing && <ProfileEditor open onClose={() => setEditing(false)} profile={profile} onApply={onApply} onDescribeWorkspace={onDescribeWorkspace} authoringNote={authoringNote} />}
  </div>;
}
