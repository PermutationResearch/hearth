import {useEffect, useRef, useState} from "react";
import {Link} from "react-router";
import type {RecordedChanges} from "../threads";
import type {Thread} from "../types";
import {useTasks} from "../queries";
import {useWorkspaceReview, type AnchorSelection, type ReviewAnchor} from "../workbench";
import {DiffReview} from "./DiffReview";
import {ErrorNote} from "./ErrorNote";
import "./Workbench.css";

/** Review state is journal-backed; the local fields are only an unsent comment draft. */
export function ReviewWorkbench({thread, changes, observedSeq, canEdit, canCompose, personId, onFeedback, initialOpen = false}: {
  thread: Thread; changes: RecordedChanges; observedSeq: number; canEdit: boolean;
  canCompose: boolean; personId?: string; onFeedback?: (text: string) => void; initialOpen?: boolean;
}) {
  const [open, setOpen] = useState(initialOpen);
  const [anchor, setAnchor] = useState<ReviewAnchor | null>(null);
  const [body, setBody] = useState("");
  const [taskId, setTaskId] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [notice, setNotice] = useState("");
  const [saveError, setSaveError] = useState<Error | null>(null);
  const submission = useRef<{fingerprint: string; id: string} | null>(null);
  const {query, add, resolve, context} = useWorkspaceReview(thread.id, changes.seq, observedSeq, open);
  const source = query.data?.source;
  const ready = source?.seq === changes.seq && query.data?.current_source_seq === changes.seq;
  useEffect(() => { setAnchor(null); setSelected([]); }, [changes.seq]);
  const choose = (selection: AnchorSelection) => {
    if (source && ready) {
      setAnchor({...selection, snapshot_seq: source.seq, snapshot_sha256: source.sha256});
      setNotice(""); setSaveError(null);
    }
  };
  const save = () => {
    if (!anchor || !body.trim()) return;
    const payload = {anchor, body: body.trim(), task_id: taskId ? Number(taskId) : null};
    const fingerprint = JSON.stringify(payload);
    if (submission.current?.fingerprint !== fingerprint) submission.current = {fingerprint, id: crypto.randomUUID()};
    add.mutate({id: submission.current.id, ...payload}, {
      onSuccess: () => {setAnchor(null); setBody(""); submission.current = null; setSaveError(null); setNotice("Comment saved. The agent has not been sent a message.");},
      onError: error => setSaveError(error),
    });
  };
  const draft = () => context.mutate(selected, {onSuccess: reply => {
    onFeedback?.(reply.text); setNotice("Feedback added to your message draft. Review it and use Send when ready.");
  }});
  return <section aria-label="Workspace review" className="review-workbench">
    <button type="button" className="secondary small" aria-expanded={open} onClick={() => setOpen(!open)}>Review feedback</button>
    <DiffReview key={changes.seq} snapshot={changes.snapshot} onAnchor={open && canEdit && ready ? choose : undefined} />
    {open && <section className="review-feedback" aria-label="Review feedback">
      {query.isPending && <p className="dim small" role="status">Loading review feedback…</p>}
      {query.error && <ErrorNote error={query.error} what="the review feedback" />}
      {query.data && !source && <p className="dim small">The captured review source is unavailable.</p>}
      {query.data && source && !ready && <p className="small dim">This is an older snapshot. Refresh changes before anchoring new feedback.</p>}
      {open && canEdit && ready && !anchor && <p className="dim small">Choose a line number to leave a comment on its captured text.</p>}
      {anchor && <div className="review-editor">
        <h3 className="small">Comment on {anchor.path}:{anchor.line_start} ({anchor.side})</h3>
        <pre className="review-quote">{anchor.quote}</pre>
        <label className="small">Review comment<textarea aria-label="Review comment" value={body} maxLength={1000} rows={3} onChange={e => setBody(e.target.value)} /></label>
        {thread.machine && <ExistingTaskSelector team={thread.team} machine={thread.machine} value={taskId} onChange={setTaskId} />}
        {saveError && <ErrorNote error={saveError} what="saving your comment" />}
        <div className="review-actions"><button type="button" className="secondary small" disabled={add.isPending || !body.trim() || !ready} onClick={save}>{add.isPending ? "Saving…" : "Save comment"}</button>
          <button type="button" className="quiet small" disabled={add.isPending} onClick={() => setAnchor(null)}>Cancel comment</button></div>
      </div>}
      {query.data?.truncated && <p className="small error" role="alert">Showing a bounded recent window of comments.</p>}
      {query.data?.comments.length === 0 && <p className="small dim">No review comments yet.</p>}
      <ul className="review-comments">{query.data?.comments.map(comment => <li key={comment.id} id={`review-${comment.id}`} className="review-comment">
        <div className="review-comment-meta small">
          {canCompose && <label><input type="checkbox" aria-label={`Include comment ${comment.id}`} disabled={comment.status !== "open" || comment.placement !== "placed"} checked={selected.includes(comment.id)} onChange={e => setSelected(old => e.target.checked ? [...old, comment.id] : old.filter(id => id !== comment.id))} /> Include</label>}
          <span>{comment.status} · {comment.placement} · {comment.created_by === personId ? "you" : "reviewer"}</span>
          {canEdit && (comment.created_by === personId || thread.started_by === personId) && <button type="button" className="quiet small" disabled={resolve.isPending} onClick={() => resolve.mutate({id: comment.id, resolved: comment.status !== "resolved"})}>{comment.status === "resolved" ? "Reopen" : "Resolve"}</button>}
        </div>
        {comment.anchor && <p className="small mono">{comment.anchor.path}:{comment.anchor.line_start} · {comment.anchor.side} · snapshot #{comment.anchor.snapshot_seq}</p>}
        <p className="review-body">{comment.body ?? "This comment's source is unavailable; its content is withheld."}</p>
        {comment.task_id !== null && thread.machine && <Link className="small" to={`/tasks/${encodeURIComponent(thread.team)}?on=${encodeURIComponent(thread.machine)}&task=${comment.task_id}`}>Task #{comment.task_id}</Link>}
      </li>)}</ul>
      {resolve.error && <ErrorNote error={resolve.error} what="updating the comment" />}
      {context.error && <ErrorNote error={context.error} what="preparing feedback" />}
      {canCompose && onFeedback && <button type="button" className="secondary small" disabled={selected.length === 0 || selected.length > 20 || context.isPending} onClick={draft}>{context.isPending ? "Preparing…" : "Add feedback to message"}</button>}
      {selected.length > 20 && <p role="alert" className="small error">Choose at most 20 comments for one message.</p>}
      {notice && <p role="status" className="small">{notice}</p>}
    </section>}
  </section>;
}

function ExistingTaskSelector({team, machine, value, onChange}: {team: string; machine: string; value: string; onChange: (id: string) => void}) {
  const tasks = useTasks(team, machine, true);
  return <><label className="small">Link existing task<select aria-label="Link existing task" value={value} onChange={e => onChange(e.target.value)}>
    <option value="">No task</option>{tasks.data?.map(task => <option key={task.id} value={task.id}>#{task.id} {task.title}</option>)}
  </select></label>{tasks.error && <ErrorNote error={tasks.error} what="the available tasks" />}</>;
}
