import { type FormEvent, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ProviderField } from "../components/ProviderField";
import { isWorkdir, WORKDIR_HINT } from "../format";
import { useCreateTeammate, useMachines, useTeammates } from "../queries";
import { can } from "../roles";
import type { Machine, Teammate, TeammateFields, ThreadMode } from "../types";

/** A team's teammates: named agents with a machine of their own, each
 * taking the work people hand it one ask at a time. */
export function Teammates() {
  const { team = "" } = useParams();
  const mates = useTeammates(team);
  const machines = useMachines(team);
  const [adding, setAdding] = useState(false);
  const homes = new Set((mates.data ?? []).map((m) => m.machine));
  const free = (machines.data ?? []).filter((m) => can(m.my_role, "steer") && !homes.has(m.name));
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Teammates</h1>
          <p className="sub">
            Named agents with a machine of their own. Hand one work and it takes it in turn; each of its threads acts as
            the person who asked.
          </p>
        </div>
        {free.length > 0 && !adding && (
          <button type="button" onClick={() => setAdding(true)}>
            New teammate
          </button>
        )}
      </div>
      {adding && <NewTeammate team={team} machines={free} onDone={() => setAdding(false)} />}
      {mates.error && <ErrorNote error={mates.error} what="the teammates" />}
      {mates.isPending && <p role="status">Loading…</p>}
      {mates.data && mates.data.length === 0 && (
        <p className="dim empty">
          No teammates yet.
          {machines.data && free.length === 0 && " A teammate needs a home: a machine you edit that is not already one's."}
        </p>
      )}
      {mates.data && mates.data.length > 0 && (
        <ul className="teammates">
          {mates.data.map((m) => (
            <li key={m.id} className="card">
              <div className="card-head">
                <h2>
                  <Link to={`/teammates/${encodeURIComponent(team)}/${encodeURIComponent(m.handle)}`}>@{m.handle}</Link>{" "}
                  <span className="dim small">{m.name}</span>
                </h2>
                <MateStatus m={m} />
              </div>
              <p className="small">{m.brief.split("\n")[0]}</p>
              <p className="dim small">
                <Where team={team} m={m} />
              </p>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

const STATUS = {
  idle: { label: "Idle", tone: "idle" },
  working: { label: "Working", tone: "busy" },
  waiting: { label: "Waits for you", tone: "warn" },
} as const;

export function MateStatus({ m }: { m: Teammate }) {
  const s = STATUS[m.status];
  return (
    <span className={`badge badge-${s.tone}`}>
      <span className="dot" aria-hidden="true" />
      {s.label}
    </span>
  );
}

/** Where it lives, what it is on, and what waits. */
export function Where({ team, m }: { team: string; m: Teammate }) {
  return (
    <>
      Lives on{" "}
      {m.machine ? (
        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.machine)}`} className="mono">
          {m.machine}
        </Link>
      ) : (
        "a deleted machine"
      )}
      {m.current && (
        <>
          {" "}
          · on <Link to={`/threads/${encodeURIComponent(m.current.id)}`}>{m.current.title}</Link>
        </>
      )}
      {m.waiting > 0 && ` · ${m.waiting} waiting`}
    </>
  );
}

function NewTeammate({ team, machines, onDone }: { team: string; machines: Machine[]; onDone: () => void }) {
  const create = useCreateTeammate(team);
  const navigate = useNavigate();
  return (
    <TeammateForm
      team={team}
      title="New teammate"
      initial={{
        handle: "",
        name: "",
        machine: machines[0]?.name ?? "",
        brief: "",
        mode: "auto",
        workdir: "~",
        verify: "",
        token_budget: 200_000,
      }}
      machines={machines.map((m) => m.name)}
      verifyMachines={machines.filter((m) => can(m.my_role, "configure")).map((m) => m.name)}
      pending={create.isPending}
      error={create.error}
      submit="Add teammate"
      onSubmit={(fields) =>
        create.mutate(
          { ...fields, name: fields.name || fields.handle },
          {
            onSuccess: (m) => {
              onDone();
              navigate(`/teammates/${encodeURIComponent(team)}/${encodeURIComponent(m.handle)}`);
            },
          },
        )
      }
      onCancel={onDone}
    />
  );
}

/** Create a teammate (with `machines` to choose its home) or edit one. */
export function TeammateForm({
  team,
  title,
  initial,
  machines,
  verifyMachines,
  verifyEditable = false,
  pending,
  error,
  submit,
  onSubmit,
  onCancel,
}: {
  team: string;
  title: string;
  initial: TeammateFields;
  /** Homes to choose from; absent when editing (the home is fixed). */
  machines?: string[];
  verifyMachines?: string[];
  verifyEditable?: boolean;
  pending: boolean;
  error: Error | null;
  submit: string;
  onSubmit: (fields: TeammateFields) => void;
  onCancel: () => void;
}) {
  const [f, setF] = useState(initial);
  const canVerify = verifyEditable || (verifyMachines?.includes(f.machine) ?? false);
  const [tried, setTried] = useState(false);
  const set = <K extends keyof TeammateFields>(k: K, v: TeammateFields[K]) => setF((old) => ({ ...old, [k]: v }));
  const problems = {
    handle: machines && !/^[a-z][a-z0-9-]{0,30}$/.test(f.handle) && "a-z, 0-9 and '-', starting with a letter.",
    brief: f.brief.trim() === "" && "Say what it is for.",
    workdir: !isWorkdir(f.workdir) && WORKDIR_HINT,
    token_budget: !(Number.isInteger(f.token_budget) && f.token_budget > 0) && "A whole number of tokens.",
  };
  function go(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (Object.values(problems).some(Boolean)) return;
    onSubmit({ ...f, name: f.name.trim(), verify: canVerify ? f.verify.trim() : initial.verify });
  }
  return (
    <form onSubmit={go} noValidate aria-label={title} className="card">
      <h2>{title}</h2>
      {machines && (
        <div className="row">
          <Field label="Handle" error={tried && problems.handle} hint="what people call it, e.g. reviewer">
            <input className="mono" value={f.handle} onChange={(e) => set("handle", e.target.value)} />
          </Field>
          <Field label="Home machine" hint="its own computer; one teammate per machine">
            <select value={f.machine} onChange={(e) => { set("machine", e.target.value); set("provider", undefined); }}>
              {machines.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
          </Field>
        </div>
      )}
      <Field label="Name (optional)">
        <input value={f.name} onChange={(e) => set("name", e.target.value)} />
      </Field>
      <Field label="Brief" error={tried && problems.brief} hint="its standing job, in a few sentences">
        <textarea rows={4} value={f.brief} onChange={(e) => set("brief", e.target.value)} />
      </Field>
      <ProviderField team={team} machine={f.machine} value={f.provider ?? "builtin"} onChange={value => set("provider", value)} />
      <div className="row">
        <Field label="Mode">
          <select value={f.mode} onChange={(e) => set("mode", e.target.value as ThreadMode)}>
            <option value="auto">auto</option>
            <option value="ask">ask</option>
          </select>
        </Field>
        <Field label="Working directory" error={tried && problems.workdir}>
          <input className="mono" value={f.workdir} onChange={(e) => set("workdir", e.target.value)} />
        </Field>
        <Field label="Check when done (optional)" hint={canVerify ? "a command, e.g. cargo test" : "Only a machine owner may set or review this executable command."}>
          <input className="mono" value={f.verify} readOnly={!canVerify} onChange={(e) => set("verify", e.target.value)} />
        </Field>
        <Field label="Token budget per thread" error={tried && problems.token_budget}>
          <input
            inputMode="numeric"
            value={String(f.token_budget)}
            onChange={(e) => set("token_budget", Number(e.target.value.replace(/[^0-9]/g, "")))}
          />
        </Field>
      </div>
      {error && <ErrorNote error={error} what="the teammate" />}
      <div className="button-row">
        <button type="button" className="secondary" onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" disabled={pending}>
          {pending ? "Saving…" : submit}
        </button>
      </div>
    </form>
  );
}
