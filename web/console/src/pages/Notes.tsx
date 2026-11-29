import { NotebookPen, Plus, Trash2, X } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Link, useLocation, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { KnowledgeAssistant } from "../components/KnowledgeAssistant";
import { Field } from "../components/Field";
import { ago, timestamp } from "../format";
import { useMe } from "../queries";
import { useMyNotes, useNoteActions, useTeamNotes } from "../notes/queries";
import { isTeamAdmin } from "../roles";
import type { NoteProposal, NotesListing } from "../types";

const NOTE_HASH = /^#note-[0-9]+$/;
const CONTROL_WHITESPACE = /[\n\r\t]/;

/** Characters one entry may hold (the server's limit too). */
export const ENTRY_MAX = 300;

/** A team's notes: every new thread in the team starts with them. Members
 * read them; team admins and owners write them. */
export function TeamNotes() {
  const { team = "" } = useParams();
  const me = useMe();
  const notes = useTeamNotes(team);
  const membership = me.data?.teams.find((t) => t.slug === team);
  const canWrite = isTeamAdmin(membership?.role);
  const [creating, setCreating] = useState(false);
  return (
    <ConsolePage title="Notes" area={membership?.name ?? team} icon={NotebookPen} description="Shared context for every new conversation."
      actions={canWrite && notes.data && <NewNote creating={creating} onToggle={() => setCreating(!creating)} />}>
      <p className="page-note">
        New team conversations start with these facts and preferences.{!canWrite && " Team admins manage them."} Procedures
        go in <Link to={`/skills/${encodeURIComponent(team)}`}>Skills</Link>, approval preferences in{" "}
        <Link to={`/rules/${encodeURIComponent(team)}`}>Rules</Link>.
      </p>
      <NotesList
        creating={creating}
        onCreate={() => setCreating(true)}
        onClose={() => setCreating(false)}
        listing={notes.data}
        error={notes.error}
        pending={notes.isPending}
        team={team}
        canWrite={canWrite}
        what={`team ${team}'s notes`}
      />
    </ConsolePage>
  );
}

/** The caller's own notes: every thread they start begins with them. */
export function MyNotes() {
  const notes = useMyNotes();
  const [creating, setCreating] = useState(false);
  return (
    <ConsolePage title="Notes" area="Account" icon={NotebookPen} description="The preferences and context your agents start with."
      actions={notes.data && <NewNote creating={creating} onToggle={() => setCreating(!creating)} />}>
      <p className="page-note">
        Every thread you start, in any team, begins with these notes. Only your threads see them, and a change reaches
        your next thread, not one already started.
      </p>
      <NotesList
        creating={creating}
        onCreate={() => setCreating(true)}
        onClose={() => setCreating(false)}
        listing={notes.data}
        error={notes.error}
        pending={notes.isPending}
        canWrite
        what="your notes"
      />
    </ConsolePage>
  );
}

function NewNote({ creating, onToggle }: { creating: boolean; onToggle: () => void }) {
  return (
    <button type="button" className="small" aria-expanded={creating} onClick={onToggle}>
      <Plus size={14} aria-hidden="true" />
      New note
    </button>
  );
}

function NotesList({
  creating,
  onCreate,
  onClose,
  listing,
  error,
  pending,
  team,
  canWrite,
  what,
}: {
  creating: boolean;
  onCreate: () => void;
  onClose: () => void;
  listing: NotesListing | undefined;
  error: unknown;
  pending: boolean;
  team?: string;
  canWrite: boolean;
  what: string;
}) {
  const { remove } = useNoteActions(team);
  const { hash } = useLocation();
  useEffect(() => {
    if (listing && NOTE_HASH.test(hash)) {
      document.getElementById(hash.slice(1))?.scrollIntoView?.({ block: "center" });
    }
  }, [listing, hash]);
  return (
    <>
      {canWrite && listing && <AddNote team={team} listing={listing} what={what} open={creating} onClose={onClose} />}
      {canWrite && listing && <Proposals team={team} listing={listing} what={what} />}
      <section className="card" aria-labelledby="notes-list">
        <div className="card-head">
          <h2 id="notes-list">{team ? "Team notes" : "Your notes"}</h2>
          {listing && (
            <span className="usage-inline">
              <meter min={0} max={listing.cap} value={listing.used} aria-label="Characters used of the cap" />
              {listing.used.toLocaleString()} of {listing.cap.toLocaleString()} characters
            </span>
          )}
        </div>
        {error != null && <ErrorNote error={error} what={what} />}
        {pending && !error && <p role="status">Loading notes…</p>}
        {listing && (
          <>
            {listing.notes.length === 0 ? (
              <div className="empty-state">
                <NotebookPen size={22} strokeWidth={1.5} aria-hidden="true" />
                <strong>No notes yet</strong>
                <p>Add a fact or preference you would otherwise explain in every conversation.</p>
                {canWrite && <button type="button" className="secondary small" onClick={onCreate}>Add the first note</button>}
              </div>
            ) : (
              <ul className="rows">
                {listing.notes.map((n) => (
                  <li key={n.id} id={`note-${n.id}`}>
                    <p className="row-text plain">{n.text}</p>
                    <div className="row-side">
                      <span title={timestamp(n.created_at_unix)}>
                        Added {ago(n.created_at_unix)}
                        {team && n.created_by ? ` by ${n.created_by}` : ""}
                      </span>
                      {n.evaluated === "unevaluated" && (
                        <span
                          className="badge badge-idle small"
                          title="Added without an eval: the team kept no eval suite with cases, or the note came before the gate."
                        >
                          Not evaluated
                        </span>
                      )}
                      {n.evaluated === "verdict" && (
                        <span className="badge badge-ok small" title={`Held in eval run ${n.eval_run ?? ""}`}>
                          Eval held
                        </span>
                      )}
                      {canWrite && (
                        <button
                          type="button"
                          className="icon-button small"
                          aria-label={`Remove note: ${n.text.slice(0, 60)}`}
                          title="Remove"
                          disabled={remove.isPending}
                          onClick={() => remove.mutate(n.id)}
                        >
                          <Trash2 size={14} aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
            )}
            {remove.error && <ErrorNote error={remove.error} what={what} />}
          </>
        )}
      </section>
    </>
  );
}

/** What is wrong with one line as typed, cap aside. */
export function lineProblem(text: string): string | null {
  const t = text.trim();
  if (CONTROL_WHITESPACE.test(t)) return "Keep a note to one line.";
  const length = [...t].length;
  if (length > ENTRY_MAX) return `At most ${ENTRY_MAX} characters (${length} now).`;
  return null;
}

/** What is wrong with an entry as typed, if anything. */
export function entryProblem(text: string, listing: NotesListing): string | null {
  const line = lineProblem(text);
  if (line) return line;
  const length = [...text.trim()].length;
  const over = listing.used + length - listing.cap;
  if (over > 0) return `That is ${over} character${over === 1 ? "" : "s"} over the cap: remove a note first.`;
  return null;
}

function AddNote({ team, listing, what, open, onClose }: { team?: string; listing: NotesListing; what: string; open: boolean; onClose: () => void }) {
  const { add } = useNoteActions(team);
  const [manual, setManual] = useState(false);
  const first = useRef<HTMLTextAreaElement>(null);
  const reviewFocus = useRef(false);
  useLayoutEffect(() => {
    if (reviewFocus.current) { first.current?.focus(); reviewFocus.current = false; }
  });
  const [text, setText] = useState("");
  const problem = text.trim() === "" ? null : entryProblem(text, listing);
  return (
    <section className="card create-panel" aria-labelledby="add-note" hidden={!open}>
      <div className="card-head">
        <h2 id="add-note">Add a note</h2>
        <button type="button" className="icon-button small" aria-label="Close add a note" title="Close" onClick={onClose}><X size={15} aria-hidden="true" /></button>
      </div>
      <p className="small dim">{team ? `For team ${team} · Used in new team conversations.` : "Personal · Used only in conversations you start."}</p>
      <KnowledgeAssistant kind="note" team={team} onDraft={value => {
        if (value.kind !== "note") return;
        setText(value.text); setManual(true); reviewFocus.current = true;
      }} />
      <details className="knowledge-details" open={manual} onToggle={e => setManual(e.currentTarget.open)}><summary>Write or edit manually</summary>
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (text.trim() !== "" && !problem) add.mutate(text.trim(), { onSuccess: () => setText("") });
        }}
      >
        <Field
          label="Note"
          error={problem ?? undefined}
          hint={problem ? undefined : `One line, at most ${ENTRY_MAX} characters.`}
        >
          <textarea ref={first} rows={2} value={text} onChange={(e) => setText(e.target.value)} />
        </Field>
        {add.error && <ErrorNote error={add.error} what={what} />}
        <button type="submit" disabled={text.trim() === "" || problem !== null || add.isPending}>
          {add.isPending ? "Adding…" : "Add note"}
        </button>
      </form>
      </details>
    </section>
  );
}

/** What a proposal would change, in words. */
export function proposalSummary(p: NoteProposal): string {
  const old = p.target?.text ?? "";
  if (p.op === "add") return p.text ?? "";
  if (p.op === "replace") return `Replace “${old}” with: ${p.text ?? ""}`;
  return `Remove: ${old}`;
}

/** Changes agents proposed, for those who may make them: accept, edit then
 * accept, or decline. None is in a prompt until it is accepted. */
function Proposals({ team, listing, what }: { team?: string; listing: NotesListing; what: string }) {
  const { decide } = useNoteActions(team);
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const problem = editing === null || draft.trim() === "" ? null : lineProblem(draft);
  return (
    <section className={listing.proposals.length > 0 ? "callout" : "callout quiet"} aria-labelledby="note-proposals">
      <div>
        <h2 id="note-proposals">Proposed by agents</h2>
        <p className="dim small">
          {listing.proposals.length > 0
            ? "None is in a prompt until accepted, and then only in threads started afterwards."
            : "None waiting."}
        </p>
      </div>
      {listing.proposals.length > 0 && <span className="chip dot tone-accent">{listing.proposals.length} waiting</span>}
      {listing.proposals.length === 0 ? null : (
        <ul className="rows">
          {listing.proposals.map((p) => {
            const summary = proposalSummary(p);
            const label = summary.slice(0, 60);
            return (
              <li key={p.id}>
                <div className="row-main">
                  <p className="row-text plain">{summary}</p>
                  {p.target && p.target.active === false && (
                    <p className="small state-warn">The entry it is about was removed since.</p>
                  )}
                  <p className="row-text" title={timestamp(p.proposed_at_unix)}>
                    From <Link to={`/threads/${encodeURIComponent(p.thread.id)}`}>{p.thread.title}</Link>,{" "}
                    {ago(p.proposed_at_unix)}
                  </p>
                </div>
                <div className="row-side">
                  {editing !== p.id && (
                    <span className="row-actions">
                      <button
                        type="button"
                        className="small"
                        aria-label={`Accept: ${label}`}
                        disabled={decide.isPending}
                        onClick={() => decide.mutate({ id: p.id, verb: "accept" })}
                      >
                        Accept
                      </button>
                      {p.op !== "remove" && (
                        <button
                          type="button"
                          className="secondary small"
                          aria-label={`Edit, then accept: ${label}`}
                          onClick={() => {
                            setEditing(p.id);
                            setDraft(p.text ?? "");
                          }}
                        >
                          Edit
                        </button>
                      )}
                      <button
                        type="button"
                        className="quiet small"
                        aria-label={`Decline: ${label}`}
                        disabled={decide.isPending}
                        onClick={() => decide.mutate({ id: p.id, verb: "decline" })}
                      >
                        Decline
                      </button>
                    </span>
                  )}
                </div>
                {editing === p.id && (
                  <form
                    className="row-full"
                    noValidate
                    onSubmit={(e) => {
                      e.preventDefault();
                      if (draft.trim() !== "" && !problem)
                        decide.mutate(
                          { id: p.id, verb: "accept", text: draft.trim() },
                          { onSuccess: () => setEditing(null) },
                        );
                    }}
                  >
                    <Field label="Edited note" error={problem ?? undefined}>
                      <textarea rows={2} value={draft} onChange={(e) => setDraft(e.target.value)} />
                    </Field>
                    <span className="row">
                      <button type="submit" disabled={draft.trim() === "" || problem !== null || decide.isPending}>
                        Accept edited
                      </button>
                      <button type="button" className="secondary" onClick={() => setEditing(null)}>
                        Cancel
                      </button>
                    </span>
                  </form>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {decide.error && <ErrorNote error={decide.error} what={what} />}
    </section>
  );
}
