import { type FormEvent, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { providerLabel } from "../components/ProviderField";
import { ago } from "../format";
import { useMachine, useTeammate, useTeammateActions } from "../queries";
import { can } from "../roles";
import { THREAD_STATE } from "../threads";
import type { TeammateAsk, TeammateDetail } from "../types";
import { MateStatus, TeammateForm, Where } from "./Teammates";

/** One teammate: what it is for, an Ask box, its inbox and its work. */
export function TeammatePage() {
  const { team = "", handle = "" } = useParams();
  const mate = useTeammate(team, handle);
  const m = mate.data;
  return (
    <>
      <p className="crumbs">
        <Link to={`/teammates/${encodeURIComponent(team)}`}>Teammates</Link> <span aria-hidden="true">/</span>{" "}
        <span className="mono">@{handle}</span>
      </p>
      {mate.error && <ErrorNote error={mate.error} what={`@${handle}`} />}
      {mate.isPending && <p role="status">Loading…</p>}
      {m && <Loaded team={team} m={m} />}
    </>
  );
}

function Loaded({ team, m }: { team: string; m: TeammateDetail }) {
  // Changing it or handing it work needs an editor on its home.
  const home = useMachine(team, m.machine ?? "");
  const steer = m.machine != null && can(home.data?.my_role, "steer");
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const waiting = m.asks.filter((a) => a.state === "queued" || a.state === "starting");
  const missed = m.asks.filter((a) => a.state === "failed" || a.state === "cancelled").slice(0, 10);
  const uncertain = m.asks.filter((a) => a.state === "uncertain");
  return (
    <>
      <div className="page-head">
        <div>
          <h1>@{m.handle}</h1>
          <p className="sub">
            {m.name} · <MateStatus m={m} /> · <Where team={team} m={m} />
          </p>
        </div>
        {steer && !editing && (
          <div className="head-actions">
            <button type="button" className="secondary" onClick={() => setEditing(true)}>
              Edit…
            </button>
            <button type="button" className="secondary" onClick={() => setRemoving(true)}>
              Remove…
            </button>
          </div>
        )}
      </div>
      {m.requires_verify_review && <p role="status">A machine owner must review and explicitly save this teammate's verification command before it can start work.</p>}
      {editing && <Edit team={team} m={m} verifyEditable={can(home.data?.my_role, "configure")} onDone={() => setEditing(false)} />}
      {steer && !m.requires_verify_review && <AskBox team={team} m={m} />}
      <section aria-labelledby="inbox" className="card">
        <h2 id="inbox">Inbox</h2>
        {waiting.length === 0 ? (
          <p className="dim">Nothing waiting.</p>
        ) : (
          <ul className="task-list">
            {waiting.map((a) => (
              <WaitingAsk key={a.id} team={team} handle={m.handle} a={a} steer={steer} />
            ))}
          </ul>
        )}
        {uncertain.length > 0 && (
          <>
            <h3>Needs reconciliation</h3>
            <ul className="task-list">
              {uncertain.map((a) => (
                <li key={a.id} className="small">
                  {firstLine(a.message)} <span className="dim">· {a.detail ?? "Start outcome is uncertain."}</span>
                </li>
              ))}
            </ul>
          </>
        )}
        {missed.length > 0 && (
          <>
            <h3>Did not start</h3>
            <ul className="task-list">
              {missed.map((a) => (
                <li key={a.id} className="small">
                  {firstLine(a.message)} <span className="dim">· {a.detail ?? a.state}</span>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>
      <section aria-labelledby="work" className="card">
        <h2 id="work">Recent work</h2>
        <p className="dim small">Each thread is told its brief, its last threads and the open tasks on its machine.</p>
        {m.work.length === 0 ? (
          <p className="dim">No threads yet.</p>
        ) : (
          <ul className="task-list">
            {m.work.map((w) => (
              <li key={w.id}>
                <Link to={`/threads/${encodeURIComponent(w.id)}`}>{w.title}</Link>{" "}
                <span className="tag">{THREAD_STATE[w.state].label}</span>
                <span className="dim small">
                  {" "}
                  · {w.routine ? `routine ${w.routine}` : `for ${w.for ?? "a former member"}`} · {ago(w.created_at_unix)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section aria-labelledby="about" className="card">
        <h2 id="about">Brief and defaults</h2>
        <p className="brief">{m.brief}</p>
        <p className="dim small">
          Threads run in <span className="mono">{m.workdir}</span>, mode {m.mode}, up to {m.token_budget.toLocaleString()}{" "}
          tokens, provider {providerLabel(m.provider ?? "builtin")}{m.model && <>, model {m.model}</>}
          {m.verify && (
            <>
              , checked with <span className="mono">{m.verify}</span>
            </>
          )}
          . Added by {m.created_by ?? "a former member"} {ago(m.created_at_unix)}.
        </p>
      </section>
      {steer && <RemoveDialog team={team} m={m} open={removing} onClose={() => setRemoving(false)} />}
    </>
  );
}

function firstLine(text: string): string {
  return text.split("\n")[0];
}

function AskBox({ team, m }: { team: string; m: TeammateDetail }) {
  const { ask } = useTeammateActions(team, m.handle);
  const [message, setMessage] = useState("");
  const [tried, setTried] = useState(false);
  const empty = message.trim() === "";
  function go(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (empty) return;
    ask.mutate(
      { message },
      {
        onSuccess: () => {
          setMessage("");
          setTried(false);
        },
      },
    );
  }
  const last = ask.data;
  return (
    <section aria-labelledby="ask" className="card">
      <h2 id="ask">Ask @{m.handle}</h2>
      <form onSubmit={go} noValidate>
        <Field
          label="What should it do?"
          error={tried && empty && "Say what you need."}
          hint={m.status === "idle" ? "it starts now, acting as you" : "it takes this after its current work, acting as you"}
        >
          <textarea rows={3} value={message} onChange={(e) => setMessage(e.target.value)} />
        </Field>
        {ask.error && <ErrorNote error={ask.error} what={`@${m.handle}`} />}
        {last && (
          <p role="status" className="small">
            {last.thread ? (
              <>
                Started: <Link to={`/threads/${encodeURIComponent(last.thread.id)}`}>{last.thread.title}</Link>
              </>
            ) : (
              "Waiting in its inbox."
            )}
          </p>
        )}
        <div className="button-row">
          <button type="submit" disabled={ask.isPending}>
            {ask.isPending ? "Asking…" : "Ask"}
          </button>
        </div>
      </form>
    </section>
  );
}

function WaitingAsk({ team, handle, a, steer }: { team: string; handle: string; a: TeammateAsk; steer: boolean }) {
  const { cancel } = useTeammateActions(team, handle);
  return (
    <li>
      {firstLine(a.message)}
      <div className="dim small">
        {a.state === "starting" ? "starting…" : "waiting"} · asked by {a.asked_by ?? "a former member"}{" "}
        {ago(a.created_at_unix)}
      </div>
      {cancel.error && <ErrorNote error={cancel.error} what="the ask" />}
      {steer && a.state === "queued" && (
        <button type="button" className="secondary small" disabled={cancel.isPending} onClick={() => cancel.mutate(a.id)}>
          Cancel
        </button>
      )}
    </li>
  );
}

function Edit({ team, m, verifyEditable, onDone }: { team: string; m: TeammateDetail; verifyEditable: boolean; onDone: () => void }) {
  const { update } = useTeammateActions(team, m.handle);
  const initial = {
    provider: m.provider === "builtin" ? undefined : m.provider,
    handle: m.handle,
    name: m.name,
    machine: m.machine ?? "",
    brief: m.brief,
    mode: m.mode,
    workdir: m.workdir,
    verify: m.verify ?? "",
    token_budget: m.token_budget,
  };
  return (
    <TeammateForm
      team={team}
      title={`Edit @${m.handle}`}
      initial={initial}
      verifyEditable={verifyEditable}
      pending={update.isPending}
      error={update.error}
      submit="Save"
      onSubmit={(fields) => {
        const change = Object.fromEntries(
          (["name", "brief", "mode", "workdir", "verify", "token_budget", "provider"] as const)
            .filter((k) => fields[k] !== initial[k] || (k === "verify" && verifyEditable && m.requires_verify_review))
            .map((k) => [k, fields[k]]),
        );
        if (Object.keys(change).length === 0) return onDone();
        update.mutate(change, { onSuccess: onDone });
      }}
      onCancel={onDone}
    />
  );
}

function RemoveDialog({ team, m, open, onClose }: { team: string; m: TeammateDetail; open: boolean; onClose: () => void }) {
  const { remove } = useTeammateActions(team, m.handle);
  const navigate = useNavigate();
  return (
    <Dialog title={`Remove @${m.handle}`} open={open} onClose={onClose}>
      <p>
        Its waiting asks are cancelled. A thread it is working on carries on. Its machine, its threads and their history
        stay.
      </p>
      {remove.error && <ErrorNote error={remove.error} what={`@${m.handle}`} />}
      <div className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button
          type="button"
          className="danger"
          disabled={remove.isPending}
          data-autofocus
          onClick={() =>
            remove.mutate(undefined, { onSuccess: () => navigate(`/teammates/${encodeURIComponent(team)}`) })
          }
        >
          Remove
        </button>
      </div>
    </Dialog>
  );
}
