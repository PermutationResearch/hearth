import { Scissors } from "lucide-react";
import { Filter } from "../components/Filter";
import { ConsolePage } from "../components/ConsolePage";
import { type FormEvent, useState } from "react";
import { Link, useParams } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ago, readableError } from "../format";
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
    <ConsolePage title="Papercuts" description="Find the friction. Make the next run better." icon={Scissors} actions={<Filter all={all} onChange={setAll} labels={["Open", "All"]} name="Show papercuts" />}>
      {cuts.error && <ErrorNote error={cuts.error} what="the papercuts" />}
      {cuts.isPending && <p role="status">Loading…</p>}
      {cuts.data && cuts.data.length === 0 && (
        <div className="card empty-state">
          <Scissors size={22} strokeWidth={1.5} aria-hidden="true" />
          <strong>{all ? "No papercuts" : "No open papercuts"}</strong>
          <p>When an agent hits the same friction again and again, it is counted here for someone to fix.</p>
        </div>
      )}
      {cuts.data && cuts.data.length > 0 && (
        <ul className="papercuts">
          {cuts.data.map((c) => (
            <li key={c.id} className="card papercut">
              <div className="papercut-head">
                <div className="row-main">
                  <h3>{c.summary}</h3>
                  <p className="row-text">
                    Seen {c.occurrences === 1 ? "once" : `${c.occurrences} times`}, last {ago(c.last_seen_unix)}
                    {c.reopened > 0 && ` · reopened ${c.reopened === 1 ? "once" : `${c.reopened} times`}`}
                    {c.last_thread && (
                      <>
                        {" "}
                        · <Link to={`/threads/${encodeURIComponent(c.last_thread)}`}>last thread</Link>
                      </>
                    )}
                  </p>
                </div>
                <div className="row-side">
                  <span className="chip">{c.category}</span>
                  <span className="chip mono">{c.kind}</span>
                  {c.resolved_at_unix == null && admin && (
                    <button type="button" className="secondary small" onClick={() => setResolving(c)}>
                      Resolve…
                    </button>
                  )}
                </div>
              </div>
              {c.last_detail && <Evidence text={c.last_detail} />}
              {c.resolved_at_unix != null && (
                <p className="small dim">
                  Resolved by {c.resolved_by ?? "someone"} {ago(c.resolved_at_unix)}: {c.resolution_note}
                </p>
              )}
            </li>
          ))}
        </ul>
      )}
      {admin && <ResolveDialog team={team} cut={resolving} onClose={() => setResolving(null)} />}
    </ConsolePage>
  );
}

/** What the agent hit, last time: a provider's error as its message, with
 * the raw output a click away; anything else as output, a few lines high. */
function Evidence({ text }: { text: string }) {
  const { message, code } = readableError(text);
  if (message === text) return <pre className="output small">{text}</pre>;
  return (
    <>
      <p className="papercut-message">
        {message}
        {code && <> <span className="chip mono">{code}</span></>}
      </p>
      <details className="raw-output">
        <summary>Raw output</summary>
        <pre className="output small">{text}</pre>
      </details>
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
