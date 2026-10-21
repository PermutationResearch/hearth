import { useState } from "react";
import { useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ago, timestamp } from "../format";
import { useMe, useMyNotes, useNoteActions, useTeamNotes } from "../queries";
import { isTeamAdmin } from "../roles";
import type { NotesListing } from "../types";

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
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Notes</h1>
          <p className="sub">{membership?.name ?? team}</p>
        </div>
      </div>
      <p className="dim">
        Every new thread in this team starts with these notes: commands, conventions, where things live, mistakes not
        to repeat. A change reaches the next thread, not one already started.
        {!canWrite && " Team admins write them."}
      </p>
      <NotesList
        listing={notes.data}
        error={notes.error}
        pending={notes.isPending}
        team={team}
        canWrite={canWrite}
        what={`team ${team}'s notes`}
      />
    </>
  );
}

/** The caller's own notes: every thread they start begins with them. */
export function MyNotes() {
  const notes = useMyNotes();
  return (
    <>
      <div className="page-head">
        <h1>Notes</h1>
      </div>
      <p className="dim">
        Every thread you start, in any team, begins with these notes about how you like to work. Only your threads see
        them. A change reaches your next thread, not one already started.
      </p>
      <NotesList
        listing={notes.data}
        error={notes.error}
        pending={notes.isPending}
        canWrite
        what="your notes"
      />
    </>
  );
}

function NotesList({
  listing,
  error,
  pending,
  team,
  canWrite,
  what,
}: {
  listing: NotesListing | undefined;
  error: unknown;
  pending: boolean;
  team?: string;
  canWrite: boolean;
  what: string;
}) {
  const { remove } = useNoteActions(team);
  return (
    <>
      <section className="card" aria-labelledby="notes-list">
        <h2 id="notes-list">{team ? "Team notes" : "Your notes"}</h2>
        {error != null && <ErrorNote error={error} what={what} />}
        {pending && !error && <p role="status">Loading notes…</p>}
        {listing && (
          <>
            <div className="notes-used">
              <meter min={0} max={listing.cap} value={listing.used} aria-label="Characters used of the cap" />
              <span className="dim small">
                {listing.used.toLocaleString()} of {listing.cap.toLocaleString()} characters
              </span>
            </div>
            {listing.notes.length === 0 ? (
              <p className="dim">No notes yet.</p>
            ) : (
              <ul className="notes">
                {listing.notes.map((n) => (
                  <li key={n.id}>
                    <p className="note-text">{n.text}</p>
                    <div className="note-meta">
                      <span className="dim small" title={timestamp(n.created_at_unix)}>
                        Added {ago(n.created_at_unix)}
                        {team && n.created_by ? ` by ${n.created_by}` : ""}
                      </span>
                      {canWrite && (
                        <button
                          type="button"
                          className="secondary"
                          aria-label={`Remove note: ${n.text.slice(0, 60)}`}
                          disabled={remove.isPending}
                          onClick={() => remove.mutate(n.id)}
                        >
                          Remove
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
      {canWrite && listing && <AddNote team={team} listing={listing} what={what} />}
    </>
  );
}

/** What is wrong with an entry as typed, if anything. */
export function entryProblem(text: string, listing: NotesListing): string | null {
  const t = text.trim();
  if (/[\n\r\t]/.test(t)) return "Keep a note to one line.";
  const length = [...t].length;
  if (length > ENTRY_MAX) return `At most ${ENTRY_MAX} characters (${length} now).`;
  const over = listing.used + length - listing.cap;
  if (over > 0) return `That is ${over} character${over === 1 ? "" : "s"} over the cap: remove a note first.`;
  return null;
}

function AddNote({ team, listing, what }: { team?: string; listing: NotesListing; what: string }) {
  const { add } = useNoteActions(team);
  const [text, setText] = useState("");
  const problem = text.trim() === "" ? null : entryProblem(text, listing);
  return (
    <section className="card" aria-labelledby="add-note">
      <h2 id="add-note">Add a note</h2>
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
          <textarea rows={2} value={text} onChange={(e) => setText(e.target.value)} />
        </Field>
        {add.error && <ErrorNote error={add.error} what={what} />}
        <button type="submit" disabled={text.trim() === "" || problem !== null || add.isPending}>
          {add.isPending ? "Adding…" : "Add note"}
        </button>
      </form>
    </section>
  );
}
