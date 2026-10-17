import { type FormEvent, useState } from "react";
import { Link, useParams } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ago } from "../format";
import { useMe, usePapercuts, useResolvePapercut } from "../queries";
import { isTeamAdmin } from "../roles";
import type { Papercut } from "../types";

/** The team's papercuts: friction the agents hit, counted, for people to
 * fix in the platform (the image, a tool, the docs) rather than in prompts. */
export function Papercuts() {
  const { team = "" } = useParams();
  const me = useMe();
  const [all, setAll] = useState(false);
  const cuts = usePapercuts(team, all);
  const [resolving, setResolving] = useState<Papercut | null>(null);
  const admin = isTeamAdmin(me.data?.teams.find((t) => t.slug === team)?.role);
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Papercuts</h1>
          <p className="sub">
            Friction agents ran into, recorded by the control plane or reported by the agent. A papercut seen again after
            it was resolved reopens.
          </p>
        </div>
        <label className="inline-form small">
          <input type="checkbox" checked={all} onChange={(e) => setAll(e.target.checked)} /> Show resolved
        </label>
      </div>
      {cuts.error && <ErrorNote error={cuts.error} what="the papercuts" />}
      {cuts.isPending && <p role="status">Loading…</p>}
      {cuts.data && cuts.data.length === 0 && <p className="dim empty">{all ? "No papercuts." : "No open papercuts."}</p>}
      {cuts.data && cuts.data.length > 0 && (
        <ul className="papercuts">
          {cuts.data.map((c) => (
            <li key={c.id} className="card">
              <div className="card-head">
                <strong>{c.summary}</strong>
                <span className="small">
                  <span className="tag">{c.category}</span> <span className="tag mono">{c.kind}</span>
                </span>
              </div>
              <p className="small">
                Seen {c.occurrences === 1 ? "once" : `${c.occurrences} times`}, last {ago(c.last_seen_unix)}
                {c.reopened > 0 && ` · reopened ${c.reopened === 1 ? "once" : `${c.reopened} times`}`}
                {c.last_thread && (
                  <>
                    {" "}
                    · <Link to={`/threads/${encodeURIComponent(c.last_thread)}`}>last thread</Link>
                  </>
                )}
              </p>
              {c.last_detail && <pre className="output small">{c.last_detail}</pre>}
              {c.resolved_at_unix != null ? (
                <p className="small dim">
                  Resolved by {c.resolved_by ?? "someone"} {ago(c.resolved_at_unix)}: {c.resolution_note}
                </p>
              ) : (
                admin && (
                  <button type="button" className="secondary" onClick={() => setResolving(c)}>
                    Resolve…
                  </button>
                )
              )}
            </li>
          ))}
        </ul>
      )}
      {admin && <ResolveDialog team={team} cut={resolving} onClose={() => setResolving(null)} />}
    </>
  );
}

function ResolveDialog({ team, cut, onClose }: { team: string; cut: Papercut | null; onClose: () => void }) {
  const resolve = useResolvePapercut(team);
  const [note, setNote] = useState("");
  const [tried, setTried] = useState(false);
  function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (!cut || !note.trim()) return;
    resolve.mutate(
      { id: cut.id, note: note.trim() },
      {
        onSuccess: () => {
          setNote("");
          setTried(false);
          onClose();
        },
      },
    );
  }
  return (
    <Dialog title="Resolve papercut" open={cut != null} onClose={onClose}>
      <form onSubmit={submit} noValidate>
        <p>{cut?.summary}</p>
        <Field label="What fixed it" error={tried && !note.trim() && "Say what changed."}>
          <textarea rows={3} value={note} onChange={(e) => setNote(e.target.value)} data-autofocus />
        </Field>
        {resolve.error && <ErrorNote error={resolve.error} what="the papercut" />}
        <div className="dialog-foot">
          <button type="button" className="secondary" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" disabled={resolve.isPending}>
            Resolve
          </button>
        </div>
      </form>
    </Dialog>
  );
}
