import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, Building2, Plus, Users } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import { api } from "../api";
import { ConsolePage } from "../components/ConsolePage";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { keys, useMe } from "../queries";

export function TeamsPage() {
  const me = useMe();
  const [creating, setCreating] = useState(false);
  const teams = me.data?.teams ?? [];
  return <ConsolePage title="Teams" icon={Building2} description="Your shared workspaces for machines, agents and knowledge."
    actions={me.data?.user.instance_admin && <button type="button" onClick={() => setCreating(true)}><Plus size={14} aria-hidden="true" />Create team</button>}>
    {me.error && <ErrorNote error={me.error} what="your teams" />}
    {me.isPending && <p role="status">Loading teams…</p>}
    {me.data && !teams.length && <section className="workspace-welcome"><span className="console-empty-symbol" aria-hidden="true"><Building2 size={26} strokeWidth={1.3} /></span><h2>Give your work a home</h2><p>A team brings your machines, conversations and shared tools together. Everything in the sidebar is ready when you join one.</p>{me.data.user.instance_admin ? <button type="button" onClick={() => setCreating(true)}>Create your first team<ArrowUpRight size={14} aria-hidden="true" /></button> : <p className="workspace-join">Ask a team owner to add <strong>{me.data.user.email ?? "your account"}</strong> from their Members page.</p>}</section>}
    {teams.length > 0 && <div className="team-directory">{teams.map(team => <article className="console-panel team-directory-card" key={team.slug}><span className="team-monogram" aria-hidden="true">{team.name.slice(0, 2).toUpperCase()}</span><div><h2><Link to={`/machines/${encodeURIComponent(team.slug)}`}>{team.name}</Link></h2><p>{team.slug} <span>· {team.role}</span></p></div><Link className="console-text-link" to={`/teams/${encodeURIComponent(team.slug)}`}><Users size={13} aria-hidden="true" />Members<ArrowUpRight size={13} aria-hidden="true" /></Link></article>)}</div>}
    <CreateTeam open={creating} close={() => setCreating(false)} />
  </ConsolePage>;
}
function CreateTeam({ open, close }: { open: boolean; close: () => void }) {
  const client = useQueryClient();
  const me = useMe();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const valid = !!name.trim() && /^[a-z](?:[a-z0-9-]{0,38}[a-z0-9])?$/.test(slug);
  const create = useMutation({ mutationFn: (body: { name: string; slug: string }) => api.post("/api/v1/teams", body),
    onSuccess: async () => { await client.invalidateQueries({ queryKey: keys.me }); setName(""); setSlug(""); close(); } });
  return <Dialog open={open && !!me.data?.user.instance_admin} onClose={close} title="Create a team"><form noValidate onSubmit={event => { event.preventDefault(); if (valid && !create.isPending) create.mutate({ name: name.trim(), slug }); }}>
    <p className="dim">Create a shared workspace. You’ll become its owner; machines are created separately.</p>
    <Field label="Team name"><input value={name} onChange={e => setName(e.target.value)} placeholder="Research studio" autoComplete="off" data-autofocus /></Field>
    <Field label="Team URL" hint="1–40 lowercase letters, numbers and hyphens. Start with a letter and end with a letter or number."><input value={slug} onChange={e => setSlug(e.target.value)} placeholder="research-studio" autoComplete="off" className="mono" /></Field>
    {create.error && <ErrorNote error={create.error} what="the new team" />}
    <footer className="dialog-foot"><button type="button" className="secondary" onClick={close}>Cancel</button><button type="submit" disabled={!valid || create.isPending}>{create.isPending ? "Creating…" : "Create team"}</button></footer>
  </form></Dialog>;
}
