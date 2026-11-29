import { type FormEvent, useId, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "../api";
import { ErrorNote } from "./ErrorNote";
import { Field } from "./Field";

const BRANCH_PREFIX = /^refs\/heads\//;
const RELATIVE_PREFIX = /^(\.\/)+/;
const TRAILING_SLASHES = /\/+$/;
const CONTROL_CHARACTER = /[\x00-\x1f\x7f]/;

interface FleetAttempt {
  id: string;
  epoch: number;
  state: string;
  base_head?: string | null;
  proposal_head?: string | null;
  review?: { decision: "approved" | "rejected"; reason?: string | null; decided_at: string } | null;
  receipt?: { durable?: boolean; path?: string } | null;
  error?: string | null;
  cleanup_state?: string | null;
  verification?: { state?: string } | null;
  integration?: { state?: string; error?: string | null } | null;
  environment?: { resource_id?: string | null; state?: string; joined?: boolean; error?: string | null } | null;
  retention?: { operation_id: string; delete_after: string; retain_hours: number; receipt?: unknown } | null;
}
interface FleetItem {
  id: string;
  task_id: number;
  state: string;
  paths?: string[];
  attempts: FleetAttempt[];
}
interface FleetRun {
  id: string;
  coordinator: string;
  state: "active" | "cancelled" | "completed";
  repo: string;
  target_ref: string;
  items: FleetItem[];
}
interface NewFleet {
  coordinator: string;
  repo: string;
  target_ref: string;
  verify: string[];
  max_parallel: number;
  max_attempts: number;
  timeout_secs: number;
}
const stateName = (state: string) => state.replaceAll("_", " ");
const fleetName = (state: FleetRun["state"]) => ({ active: "Active", cancelled: "Cancelled", completed: "Completed" })[state];

/** A projection of PostgreSQL fleet outcomes. An agent's submitted proposal
 * remains distinct from verification, publication, and worker cleanup. */
export function FleetPanel({ threadId, canEdit }: { threadId: string; canEdit: boolean }) {
  const heading = useId();
  const client = useQueryClient();
  const key = ["thread-fleets", threadId];
  const runs = useQuery<FleetRun[]>({
    queryKey: key,
    queryFn: () => api.get(`/api/v1/threads/${p(threadId)}/fleets`),
    refetchInterval: (query) => query.state.data?.some((run) => run.state === "active"
      || run.items.some((item) => item.attempts.some((a) => a.environment && a.environment.state !== "destroyed"))) ? 5000 : false,
  });
  const accept = (changed: FleetRun) => {
    client.setQueryData<FleetRun[]>(key, (previous) => [changed, ...(previous ?? []).filter((r) => r.id !== changed.id)]);
    void client.invalidateQueries({ queryKey: key });
  };
  return <section className="card" aria-labelledby={heading}>
    <div className="card-head">
      <h2 id={heading}>Fleet work</h2>
      <button type="button" className="secondary small" disabled={runs.isFetching} onClick={() => { void runs.refetch(); }}>Refresh fleet work</button>
    </div>
    <p className="dim small">Independent tasks run on separate workers. Each proposal waits for a person’s approval, then enters the repository after sequential verification and merging.</p>
    {runs.isPending && <p role="status">Loading fleet work…</p>}
    {runs.error && <ErrorNote error={runs.error} what="fleet work" />}
    {runs.data?.length === 0 && <p className="dim">No fleet work yet.</p>}
    {runs.data?.map((run) => <RunCard key={run.id} run={run} canEdit={canEdit} onChange={accept} />)}
    {canEdit && <CreateFleet threadId={threadId} onCreate={accept} />}
  </section>;
}

function RunCard({ run, canEdit, onChange }: { run: FleetRun; canEdit: boolean; onChange: (run: FleetRun) => void }) {
  const complete = useMutation({ mutationFn: () => api.post<FleetRun>(`/api/v1/fleets/${p(run.id)}/complete`), onSuccess: onChange });
  const cancel = useMutation({ mutationFn: () => api.post<FleetRun>(`/api/v1/fleets/${p(run.id)}/cancel`), onSuccess: onChange });
  return <article className="card" aria-label={`Fleet ${run.id.slice(0, 8)}`}>
    <div className="card-head">
      <h3><span className="tag">{fleetName(run.state)}</span> <span className="mono small">{run.target_ref.replace(BRANCH_PREFIX, "")}</span></h3>
      {canEdit && run.state === "active" && run.items.length > 0 && run.items.every(item => item.state === "integrated") && <button type="button" className="secondary small" disabled={complete.isPending || cancel.isPending} onClick={() => complete.mutate()}>
        {complete.isPending ? "Completing fleet…" : "Complete fleet"}
      </button>}
      {canEdit && run.state === "active" && <button type="button" className="secondary small" disabled={cancel.isPending} onClick={() => cancel.mutate()}>
        {cancel.isPending ? "Requesting cancellation…" : "Cancel fleet"}
      </button>}
    </div>
    <p className="mono small">{run.repo}</p>
    {cancel.isPending && <p role="status">Cancellation requested. Waiting for the control plane…</p>}
    {complete.error && <ErrorNote error={complete.error} what="fleet completion" />}
    {cancel.error && <ErrorNote error={cancel.error} what="fleet cancellation" />}
    {run.state === "cancelled" && <p className="dim small">New work is cancelled. Worker shutdown and artifact retention are reported separately below.</p>}
    {run.items.length === 0 ? <p className="dim small">No tasks queued.</p> : <ul className="task-cards">
      {run.items.map((item) => <li key={item.id} className="task-card">
        <h4>Task #{item.task_id}</h4>
        <p><span className="tag">{stateName(item.state)}</span></p>
        {item.paths && <p className="mono small">{item.paths.join(", ")}</p>}
        {item.attempts.length === 0 && <p className="dim small">Waiting for an available worker.</p>}
        {item.attempts.map((attempt) => <Attempt key={attempt.id} attempt={attempt} runId={run.id} canEdit={canEdit} onChange={onChange} />)}
      </li>)}
    </ul>}
    {canEdit && run.state === "active" && <QueueTask runId={run.id} onQueued={onChange} />}
  </article>;
}

function Attempt({ attempt, runId, canEdit, onChange }: { attempt: FleetAttempt; runId: string; canEdit: boolean; onChange: (run: FleetRun) => void }) {
  const verification = attempt.verification?.state ?? attempt.integration?.state;
  const environment = attempt.environment;
  const cleanup = attempt.cleanup_state ?? (environment?.state && ["stopping", "stopped", "destroying", "destroyed", "uncertain"].includes(environment.state) ? environment.state : null);
  const error = attempt.error ?? attempt.integration?.error ?? environment?.error;
  return <div className="small">
    <p>Attempt {attempt.epoch} · {stateName(attempt.state)}</p>
    {attempt.state === "uncertain" && <p className="state-warn">Worker outcome is unknown. Inspect the attempt and its evidence before requesting new work.</p>}
    {cleanup === "uncertain" && <p className="state-warn">Worker cleanup is uncertain. Inspect the worker before taking further action.</p>}
    <dl className="telemetry-facts">
      <dt>Worker</dt><dd className="mono">{environment?.resource_id ?? "Not assigned"}</dd>
      <dt>Proposal</dt><dd>{attempt.proposal_head ? <code title={attempt.proposal_head}>{attempt.proposal_head.slice(0, 12)}</code> : "Not submitted"}</dd>
    </dl>
    <p>Verification: {verification ? stateName(verification) : "not reported"}</p>
    <p>Cleanup: {cleanup ? stateName(cleanup) : "not reported"}</p>
    {attempt.receipt?.durable === true && <details><summary>Artifact receipt recorded</summary><p className="mono small">{attempt.receipt.path ?? "Storage reference retained by Hearth"}</p></details>}
    {error && <p className="error" role="alert">{error}</p>}
    {attempt.state === "awaiting_review" && <LandingReview attempt={attempt} runId={runId} canEdit={canEdit} onChange={onChange} />}
    <WorkerRetention attempt={attempt} runId={runId} canEdit={canEdit} onChange={onChange} />
  </div>;
}

/** A received proposal parks here until a person with editor access decides;
 * approval lets the supervisor verify and merge it, rejection fails the attempt. */
function LandingReview({ attempt, runId, canEdit, onChange }: { attempt: FleetAttempt; runId: string; canEdit: boolean; onChange: (run: FleetRun) => void }) {
  const [reason, setReason] = useState("");
  const decide = useMutation({
    mutationFn: (body: { decision: "approved" | "rejected"; reason?: string }) =>
      api.post<FleetRun>(`/api/v1/fleets/${p(runId)}/attempts/${p(attempt.id)}/review`, body),
    onSuccess: (run) => { setReason(""); onChange(run); },
  });
  if (attempt.review?.decision === "approved") return <p role="status">Approved. Waiting to be verified and merged.</p>;
  const range = attempt.base_head && attempt.proposal_head ? `git diff ${attempt.base_head} ${attempt.proposal_head}` : null;
  const send = (decision: "approved" | "rejected") => {
    const trimmed = reason.trim();
    decide.mutate(trimmed ? { decision, reason: trimmed } : { decision });
  };
  return <div aria-label={`Landing review for attempt ${attempt.epoch}`} role="group">
    <p><strong>Waiting for review.</strong> This proposal lands only after a person with editor access approves it.</p>
    {range && <p className="small">Review the change with <code>{range}</code></p>}
    {!canEdit ? <p className="dim small">Ask someone with editor access to review it.</p> : <>
      <Field label="Review note" hint="Optional, at most 2000 characters. Recorded with your decision."><textarea value={reason} maxLength={2000} rows={2} onChange={(e) => setReason(e.target.value)} /></Field>
      {decide.error && <ErrorNote error={decide.error} what="landing review" />}
      <button type="button" className="small" disabled={decide.isPending} onClick={() => send("approved")}>{decide.isPending ? "Recording decision…" : "Approve landing"}</button>
      {" "}
      <button type="button" className="secondary small" disabled={decide.isPending} onClick={() => send("rejected")}>Reject proposal</button>
    </>}
  </div>;
}

function WorkerRetention({ attempt, runId, canEdit, onChange }: { attempt: FleetAttempt; runId: string; canEdit: boolean; onChange: (run: FleetRun) => void }) {
  const [hours, setHours] = useState(24);
  const [acknowledged, setAcknowledged] = useState(false);
  const authorize = useMutation({
    mutationFn: (body: { resource: string; retain_hours: number; acknowledge_discard: boolean }) =>
      api.post<FleetRun>(`/api/v1/fleets/${p(runId)}/attempts/${p(attempt.id)}/retention`, body),
    onSuccess: onChange,
  });
  const retention = attempt.retention;
  if (retention) {
    const date = new Date(retention.delete_after);
    const receiptRecorded = typeof retention.receipt === "object" && retention.receipt !== null && !Array.isArray(retention.receipt);
    return <div>
      <p>Worker deletion after <time dateTime={retention.delete_after}>{Number.isNaN(date.valueOf()) ? retention.delete_after : date.toLocaleString()}</time> · retention {retention.retain_hours} hours</p>
      <p>{receiptRecorded ? "Retirement receipt recorded" : "Retirement pending"}</p>
      <p className="dim small">Authorization <code>{retention.operation_id}</code></p>
    </div>;
  }
  if (!canEdit || attempt.environment?.state !== "stopped" || attempt.environment.joined !== true
    || attempt.receipt != null || !["uncertain", "failed", "cancelled"].includes(attempt.state)) return null;
  const resource = attempt.environment.resource_id;
  const validHours = Number.isInteger(hours) && hours >= 1 && hours <= 168;
  function submit(event: FormEvent) {
    event.preventDefault();
    if (!resource || !acknowledged || !validHours || authorize.isPending) return;
    authorize.mutate({ resource, retain_hours: hours, acknowledge_discard: true });
  }
  return <details><summary>Retire stopped worker</summary>
    <form aria-label={`Worker retention for attempt ${attempt.epoch}`} onSubmit={submit}>
      <p>Uncollected worker changes will be permanently deleted after this window. Hearth keeps diagnostic records and task history.</p>
      <p>Worker <code>{resource ?? "Not reported"}</code></p>
      <Field label="Retention hours" hint="1 to 168 hours before deletion."><input type="number" min={1} max={168} step={1} value={hours} onChange={event => setHours(Number(event.target.value))} required /></Field>
      <label><input type="checkbox" checked={acknowledged} onChange={event => setAcknowledged(event.target.checked)} /> I authorize deletion of uncollected worker changes after the retention window.</label>
      {!resource && <p className="dim small">Worker identity is required before retirement can be authorized.</p>}
      {authorize.error && <ErrorNote error={authorize.error} what="worker retirement authorization" />}
      <button type="submit" className="secondary small" disabled={!acknowledged || !validHours || !resource || authorize.isPending}>{authorize.isPending ? "Authorizing retirement…" : "Authorize worker retirement"}</button>
    </form>
  </details>;
}

function CreateFleet({ threadId, onCreate }: { threadId: string; onCreate: (run: FleetRun) => void }) {
  const [repo, setRepo] = useState("");
  const [target, setTarget] = useState("");
  const [verify, setVerify] = useState("");
  const [parallel, setParallel] = useState(2);
  const [attempts, setAttempts] = useState(2);
  const [timeout, setTimeout] = useState(1800);
  const [problem, setProblem] = useState<string | null>(null);
  const create = useMutation({ mutationFn: (body: NewFleet) => api.post<FleetRun>("/api/v1/fleets", body), onSuccess: (run) => { setProblem(null); onCreate(run); } });
  function submit(event: FormEvent) {
    event.preventDefault();
    const checks = verify.split("\n").map((line) => line.trim()).filter(Boolean);
    const ref = target.trim().startsWith("refs/heads/") ? target.trim() : `refs/heads/${target.trim()}`;
    if (!repo.trim().startsWith("/") || !target.trim() || !checks.length || checks.length > 16
      || !Number.isInteger(parallel) || parallel < 1 || parallel > 4
      || !Number.isInteger(attempts) || attempts < 1 || attempts > 10
      || !Number.isInteger(timeout) || timeout < 1 || timeout > 86400) {
      setProblem("Choose an absolute repository path, a target branch, verification commands, and limits within the shown ranges."); return;
    }
    setProblem(null);
    create.mutate({ coordinator: threadId, repo: repo.trim(), target_ref: ref, verify: checks, max_parallel: parallel, max_attempts: attempts, timeout_secs: timeout });
  }
  return <details><summary>New fleet</summary><form onSubmit={submit} aria-label="New fleet">
    <Field label="Repository" hint="Absolute path on the thread’s machine."><input value={repo} onChange={(e) => setRepo(e.target.value)} required maxLength={4096} /></Field>
    <Field label="Target branch"><input value={target} onChange={(e) => setTarget(e.target.value)} required /></Field>
    <Field label="Verification command" hint="One check command per line. Every check must pass before merging."><textarea value={verify} onChange={(e) => setVerify(e.target.value)} required rows={3} /></Field>
    <details><summary>Limits</summary>
      <Field label="Parallel workers" hint="1 to 4"><input type="number" min={1} max={4} value={parallel} onChange={(e) => setParallel(Number(e.target.value))} /></Field>
      <Field label="Attempts per task" hint="1 to 10"><input type="number" min={1} max={10} value={attempts} onChange={(e) => setAttempts(Number(e.target.value))} /></Field>
      <Field label="Task timeout in seconds" hint="1 to 86400"><input type="number" min={1} max={86400} value={timeout} onChange={(e) => setTimeout(Number(e.target.value))} /></Field>
    </details>
    {problem && <p role="alert" className="error">{problem}</p>}
    {create.error && <ErrorNote error={create.error} what="fleet creation" />}
    <button type="submit" disabled={create.isPending}>{create.isPending ? "Creating fleet…" : "Create fleet"}</button>
  </form></details>;
}

function QueueTask({ runId, onQueued }: { runId: string; onQueued: (run: FleetRun) => void }) {
  const [task, setTask] = useState("");
  const [scope, setScope] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const queue = useMutation({ mutationFn: (body: { task: number; paths: string[] }) => api.post<FleetRun>(`/api/v1/fleets/${p(runId)}/items`, body), onSuccess: (run) => { setTask(""); setScope(""); setProblem(null); onQueued(run); } });
  function submit(event: FormEvent) {
    event.preventDefault();
    const id = Number(task);
    const paths = [...new Set(scope.split("\n").map((line) => line.trim().replace(RELATIVE_PREFIX, "").replace(TRAILING_SLASHES, "")).filter(Boolean))];
    if (!Number.isSafeInteger(id) || id < 1 || !paths.length || paths.length > 100
      || paths.some((path) => path !== "*" && (path.startsWith("/") || path.includes("\\") || CONTROL_CHARACTER.test(path)
        || path.length > 4096 || path.split("/").some((part) => !part || part === "." || part === ".." || part === ".git")))) {
      setProblem("Choose an existing task number and repository-relative paths that stay inside the repository."); return;
    }
    setProblem(null); queue.mutate({ task: id, paths });
  }
  return <form onSubmit={submit} aria-label="Queue existing task">
    <Field label="Task number" hint="An existing task on this machine."><input type="number" min={1} step={1} value={task} onChange={(e) => setTask(e.target.value)} required /></Field>
    <Field label="Work scope" hint="One repository-relative file or directory per line. Use * for the whole repository."><textarea value={scope} onChange={(e) => setScope(e.target.value)} required rows={3} /></Field>
    {problem && <p role="alert" className="error">{problem}</p>}
    {queue.error && <ErrorNote error={queue.error} what="task queueing" />}
    <button type="submit" disabled={queue.isPending}>{queue.isPending ? "Queueing task…" : "Queue task"}</button>
  </form>;
}
