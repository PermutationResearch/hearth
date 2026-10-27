import { useId, useRef, useState } from "react";
import { Link } from "react-router";
import { knowledgePrompt, readKnowledgeDraft, type KnowledgeDraft, type KnowledgeKind } from "../knowledgeDrafts";
import { useMachines, useMe, useStartThread, useThreadActions } from "../queries";
import { can } from "../roles";
import { useThreadEvents } from "../useThreadEvents";
import { ErrorNote } from "./ErrorNote";
import { Field } from "./Field";

const examples: Record<KnowledgeKind, string> = {
  note: "We write dates as day/month/year and prefer short weekly updates.",
  skill: "Before sending a weekly update, gather completed work, list blockers, and ask me to review it.",
  rule: "Ask me before running git push.",
};

/** AI drafts use the existing thread engine; knowledge is saved only by the parent form. */
export function KnowledgeAssistant({ kind, team, onDraft }: {
  kind: KnowledgeKind; team?: string; onDraft: (draft: KnowledgeDraft) => void;
}) {
  const me = useMe();
  const teams = me.data?.teams ?? [];
  const [chosen, setChosen] = useState("");
  const selected = team ?? (teams.length === 1 ? teams[0].slug : chosen);
  return <div className="knowledge-assistant">
    <h3>Describe it in your own words</h3>
    <p className="dim small">AI turns your request into an editable draft. Review it below before saving.</p>
    {!team && <>
      <p className="small">Saved to your personal notes. The drafting conversation uses the selected team's workspace and normal model usage.</p>
      <Field label="Team for the drafting conversation" hint="Your request will be part of this team's conversation history.">
        <select value={selected} onChange={e => setChosen(e.target.value)}>
          <option value="">Choose a team</option>
          {teams.map(t => <option key={t.slug} value={t.slug}>{t.name}</option>)}
        </select>
      </Field>
    </>}
    {selected ? <DraftComposer key={`${kind}:${selected}`} kind={kind} team={selected}
      scope={team ? `team ${team}` : "your personal notes"} onDraft={onDraft} />
      : <p className="dim small">Choose a team to draft with AI, or write manually below.</p>}
  </div>;
}

function DraftComposer({ kind, team, scope, onDraft }: {
  kind: KnowledgeKind; team: string; scope: string; onDraft: (draft: KnowledgeDraft) => void;
}) {
  const machines = useMachines(team);
  const start = useStartThread(team);
  const [intent, setIntent] = useState("");
  const [machine, setMachine] = useState("");
  const [thread, setThread] = useState<string | null>(null);
  const pending = useRef(false);
  const available = (machines.data ?? []).filter(m => m.state === "running" && can(m.my_role, "steer"));
  const on = available.find(m => m.name === machine)?.name ?? available[0]?.name ?? "";
  const id = useId();
  return <>
    {!thread && <form onSubmit={e => {
      e.preventDefault();
      if (!intent.trim() || !on || pending.current) return;
      pending.current = true;
      start.mutate({ machine: on, message: knowledgePrompt(kind, intent.trim(), scope), mode: "ask",
        provider: "builtin", title: `Draft a ${kind}`, token_budget: 20_000 }, {
        onSuccess: t => setThread(t.id), onSettled: () => { pending.current = false; },
      });
    }}>
      <Field label="What should the agent know or do?" hint={`For ${scope}. For example: ${examples[kind]}`}>
        <textarea rows={3} maxLength={4000} value={intent} disabled={start.isPending} onChange={e => setIntent(e.target.value)} />
      </Field>
      <div className="knowledge-draft-controls">
        <label htmlFor={id}>Drafting workspace</label>
        <select id={id} value={on} onChange={e => setMachine(e.target.value)} disabled={start.isPending}>
          {!on && <option value="">No running workspace available</option>}
          {available.map(m => <option key={m.name} value={m.name}>{m.name}</option>)}
        </select>
        <button type="submit" disabled={!intent.trim() || !on || start.isPending}>{start.isPending ? "Starting…" : "Draft with AI"}</button>
      </div>
      <p className="dim small">Uses your configured model in an Ask-mode conversation. Normal usage applies. You can open or stop it there if you leave this page.</p>
      {machines.data && !on && <p className="small">Start a workspace you can edit in <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link>, or write manually below.</p>}
      {machines.error && <ErrorNote error={machines.error} what="drafting workspaces" />}
      {start.error && <ErrorNote error={start.error} what="the drafting conversation" />}
    </form>}
    {thread && <DraftResult id={thread} kind={kind} onDraft={onDraft} onAgain={() => { setThread(null); start.reset(); }} />}
  </>;
}

function DraftResult({ id, kind, onDraft, onAgain }: {
  id: string; kind: KnowledgeKind; onDraft: (draft: KnowledgeDraft) => void; onAgain: () => void;
}) {
  const events = useThreadEvents(id);
  const { cancel } = useThreadActions(id);
  const journal = events.live.events;
  const terminal = [...journal].reverse().find(e => ["turn.completed", "turn.failed", "turn.cancelled", "thread.stopped"].includes(e.kind));
  const complete = terminal?.kind === "turn.completed";
  const reply = [...journal].reverse().find(e => e.kind === "assistant.message" && typeof e.payload.text === "string");
  const draft = complete && reply ? readKnowledgeDraft(kind, String(reply.payload.text)) : null;
  const connectionIssue = events.error && (events.error.includes("Could not read")
    ? "We could not read the drafting conversation. Open it to continue."
    : "Connection interrupted. Open the conversation for its current status; any completed draft received here is still available.");
  const waiting = journal.some(e => e.kind === "tool.pending") && !terminal;
  return <div className="knowledge-result">
    <p role="status">{complete ? (draft ? "Draft ready for your review." : "The conversation finished, but its draft needs attention.") : terminal ? "The draft did not finish. Open the conversation to see what happened, or try again." : waiting ? "The conversation needs attention. Open it to review the request, or stop the draft." : "Drafting… You can keep working while the conversation runs."}</p>
    {connectionIssue && <p className="small state-warn">{connectionIssue}</p>}
    {complete && !draft && <p className="state-warn">We could not turn this reply into a draft. Open the conversation to read it, or try again.</p>}
    {draft && <>
      <div className="knowledge-preview" aria-label="AI draft preview">
        {draft.kind === "note" ? <p>{draft.text}</p> : draft.kind === "skill" ? <><strong>{draft.name}</strong><p>{draft.description}</p><pre>{draft.body}</pre></>
          : <><strong>{draft.decision === "ask" ? "Ask for approval" : draft.decision === "deny" ? "Block matching calls" : "Allow without asking"}</strong><p><code>{draft.tool}{draft.command ? ` · ${draft.command}` : " · all calls"}</code></p><p>{draft.reason}</p></>}
      </div>
      <p className="dim small">This suggestion has not been saved or verified. Review draft fills the editable form below and replaces its current text.</p>
      <button type="button" onClick={() => onDraft(draft)}>Review draft</button>
    </>}
    <div className="button-row">
      <Link to={`/threads/${encodeURIComponent(id)}`}>Open conversation</Link>
      {!terminal && <button type="button" className="secondary" disabled={cancel.isPending} onClick={() => cancel.mutate()}>{cancel.isPending ? "Stopping…" : "Stop draft"}</button>}
      {terminal && <button type="button" className="secondary" onClick={onAgain}>Draft another</button>}
    </div>
    {cancel.error && <ErrorNote error={cancel.error} what="stopping the draft" />}
  </div>;
}
