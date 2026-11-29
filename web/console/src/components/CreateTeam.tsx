import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../api";
import { keys, useMe } from "../queries";
import { Dialog } from "./Dialog";
import { ErrorNote } from "./ErrorNote";
import { Field } from "./Field";

const TEAM_NAME = /^[a-z](?:[a-z0-9-]{0,38}[a-z0-9])?$/;

export function CreateTeam({ open, close }: { open: boolean; close: () => void }) {
  const client = useQueryClient();
  const me = useMe();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const valid = !!name.trim() && TEAM_NAME.test(slug);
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
