import { useEffect, useRef, useState } from "react";
import { Dialog } from "../components/Dialog";
import { BUNDLED_PROFILES, exportProfile, parseProfile, type LayoutNode, type UiProfile } from "./profile";

export type DescribeWorkspace = (description: string, current: UiProfile, signal?: AbortSignal) => Promise<unknown>;
function LayoutPreview({ node }: { node: LayoutNode }) {
  if (node.kind === "slot") return <div className="profile-preview-slot">{node.slot}</div>;
  return <div className={`profile-preview-node preview-${node.kind}`}>{node.children.map((child, i) => <LayoutPreview key={i} node={child} />)}</div>;
}
/** The preview mounts only configuration, never tool or payment controls. */
export function ProfileEditor({ open, onClose, profile, onApply, onDescribeWorkspace, authoringNote }: {
  open: boolean; onClose: () => void; profile: UiProfile; onApply: (profile: UiProfile) => void; onDescribeWorkspace?: DescribeWorkspace; authoringNote?: string;
}) {
  const [source, setSource] = useState(() => exportProfile(profile));
  const [candidate, setCandidate] = useState(profile);
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  function preview(text = source) {
    try { const parsed = parseProfile(JSON.parse(text)); setCandidate(parsed); setError(null); return parsed; }
    catch (cause) { setError(cause instanceof Error ? cause.message : "Could not read this profile."); return null; }
  }
  async function describe() {
    if (!onDescribeWorkspace || !description.trim() || busy) return;
    const controller = new AbortController();
    request.current = controller;
    setBusy(true);
    try { const next = parseProfile(await onDescribeWorkspace(description, profile, controller.signal)); if (!controller.signal.aborted) { setSource(exportProfile(next)); setCandidate(next); setError(null); } }
    catch (cause) { if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : "Could not create a layout."); }
    finally { request.current = null; if (!controller.signal.aborted) setBusy(false); }
  }
  return <Dialog open={open} title="Workspace appearance" onClose={onClose} wide>
    <p className="small dim">A profile changes presentation. The thread's provider, permissions, approvals and budget remain Hearth's.</p>
    <label className="field">Describe your workspace<textarea value={description} maxLength={5000} onChange={e => setDescription(e.target.value)} placeholder="Minimal chat, with generated reports on the right" /></label>
    <button type="button" className="secondary" disabled={!onDescribeWorkspace || !description.trim() || busy} onClick={() => void describe()}>{busy ? "Creating…" : "Create layout from description"}</button>
    <p className="small dim">{onDescribeWorkspace || busy ? "Creates a visible, metered request in this conversation. Its recorded reply becomes a preview; nothing is applied automatically." : authoringNote ?? "AI layout authoring is not configured. Choose a preset or edit/import its declarative JSON below."}</p>
    <label className="field">Start from<select defaultValue="" onChange={e => {
      const selected = BUNDLED_PROFILES.find(item => item.id === e.target.value);
      if (selected) { setSource(exportProfile(selected)); setCandidate(selected); setError(null); }
    }}><option value="" disabled>Choose a preset</option>{BUNDLED_PROFILES.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></label>
    <label className="field">Profile JSON<textarea className="profile-source mono" value={source} onChange={e => setSource(e.target.value)} spellCheck={false} /></label>
    <label className="field">Import profile<input type="file" accept="application/json,.json" onChange={async e => {
      const file = e.target.files?.[0]; if (!file) return;
      try { const text = await file.text(); setSource(text); preview(text); } catch { setError("Could not read this file."); }
    }} /></label>
    {error && <p role="alert">{error}</p>}
    <div className="profile-preview" aria-label="Layout preview"><LayoutPreview node={candidate.layout} /></div>
    <div className="actions">
      <button type="button" className="secondary" onClick={() => preview()}>Preview JSON</button>
      <button type="button" className="primary" onClick={() => { const next = preview(); if (next) { onApply(next); onClose(); } }}>Apply profile</button>
      <a className="button secondary" download={`${candidate.id}.json`} href={`data:application/json;charset=utf-8,${encodeURIComponent(exportProfile(candidate))}`}>Export profile</a>
    </div>
  </Dialog>;
}
