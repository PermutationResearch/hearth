import { type FormEvent, useState } from "react";
import { Link } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { TableWrap } from "../components/TableWrap";
import { ago, isWorkdir, WORKDIR_HINT } from "../format";
import { budgetLeft, checkResult, isOpen, LOOP_STATE, progress, STARTING_PROMPT } from "../loops";
import { useCreateLoop, useLoop, useLoopActions, useLoops, useMe } from "../queries";
import { can } from "../roles";
import { THREAD_STATE } from "../threads";
import type { Loop, LoopIteration, Machine, ThreadMode } from "../types";

const NON_DIGIT = /[^0-9]/g;

/** A machine's loops (docs/plans/loops.md, phase 2): one prompt, a fresh
 * thread each time, until a command on the machine passes. Each loop shows
 * its iterations, the check's result after each, tokens and the budget left. */
export function Loops({ team, m }: { team: string; m: Machine }) {
  const loops = useLoops(team, m.name);
  const steer = can(m.my_role, "steer");
  const [adding, setAdding] = useState(false);
  const list = loops.data ?? [];
  if (!steer && list.length === 0 && !loops.error) return null;
  return (
    <section aria-labelledby="loops" className="card" id="loops">
      <div className="card-head">
        <h2 id="loops">Loops</h2>
        {steer && !adding && (
          <button type="button" className="secondary small" onClick={() => setAdding(true)}>
            New loop
          </button>
        )}
      </div>
      <p className="dim small">
        One prompt, a fresh thread each time, until a check on the machine passes. Each iteration starts with no
        memory: the work carries over in the files. Saying it is done does not end a loop; only the check, its caps
        or a person do.
      </p>
      {loops.error && <ErrorNote error={loops.error} what="the loops" />}
      {adding && <NewLoopForm team={team} machine={m.name} onDone={() => setAdding(false)} />}
      {loops.data && list.length === 0 && !adding && <p className="dim">No loops yet.</p>}
      {list.length > 0 && (
        <ul className="task-list">
          {list.map((l) => (
            <LoopRow key={l.id} l={l} team={team} machine={m.name} steer={steer} />
          ))}
        </ul>
      )}
    </section>
  );
}

function LoopRow({ l, team, machine, steer }: { l: Loop; team: string; machine: string; steer: boolean }) {
  const act = useLoopActions(team, machine, l.id);
  const me = useMe();
  const [shown, setShown] = useState(false);
  const [stopping, setStopping] = useState(false);
  const s = LOOP_STATE[l.state];
  const mine = me.data?.user.id === l.started_by_id;
  const error = act.pause.error ?? act.resume.error;
  const current = l.current && isOpen(l.state) ? l.current : null;
  return (
    <li>
      <span className={`badge badge-${s.tone}`}>
        <span className="dot" aria-hidden="true" />
        {s.label}
      </span>{" "}
      <strong>{l.prompt.split("\n")[0]}</strong>
      <div className="small">
        Check <span className="mono">{l.exit}</span> <span className="dim">in</span>{" "}
        <span className="mono">{l.workdir}</span>
      </div>
      <div className="dim small">
        {progress(l)} · {l.tokens_used.toLocaleString()} of {l.token_budget.toLocaleString()} tokens,{" "}
        {budgetLeft(l).toLocaleString()} left · started by {l.started_by ?? "a former member"}{" "}
        {ago(l.created_at_unix)}
      </div>
      {current && (
        <div className="small">
          Iteration {current.number}:{" "}
          <Link to={`/threads/${encodeURIComponent(current.thread)}`}>its thread</Link>{" "}
          <span className="dim">({THREAD_STATE[current.state].label.toLowerCase()})</span>
        </div>
      )}
      {l.reason && (
        <div className="small">
          {l.state === "paused" ? "Paused" : "Why"}: {l.reason}
        </div>
      )}
      {error && <ErrorNote error={error} what="the loop" />}
      <div className="inline-form">
        <button type="button" className="secondary small" aria-expanded={shown} onClick={() => setShown(!shown)}>
          {shown ? "Hide iterations" : "Iterations"}
        </button>
        {steer && l.state === "running" && (
          <button type="button" className="secondary small" disabled={act.pause.isPending} onClick={() => act.pause.mutate()}>
            Pause
          </button>
        )}
        {steer && mine && l.state === "paused" && (
          <button type="button" className="secondary small" disabled={act.resume.isPending} onClick={() => act.resume.mutate()}>
            Resume
          </button>
        )}
        {steer && (l.state === "running" || l.state === "paused") && (
          <button type="button" className="secondary small" onClick={() => setStopping(true)}>
            Stop…
          </button>
        )}
      </div>
      {shown && <Iterations team={team} machine={machine} id={l.id} />}
      {steer && (
        <StopLoopDialog team={team} machine={machine} id={l.id} open={stopping} onClose={() => setStopping(false)} />
      )}
    </li>
  );
}

function Iterations({ team, machine, id }: { team: string; machine: string; id: string }) {
  const one = useLoop(team, machine, id, true);
  const its = one.data?.iterations ?? [];
  return (
    <div className="loop-iterations">
      {one.error && <ErrorNote error={one.error} what="the iterations" />}
      {one.isPending && <p role="status">Loading…</p>}
      {one.data && its.length === 0 && <p className="dim small">No iteration has finished yet.</p>}
      {its.length > 0 && <IterationTable its={its} />}
    </div>
  );
}

function IterationTable({ its }: { its: LoopIteration[] }) {
  return (
    <TableWrap label="Iterations">
      <table>
        <thead>
          <tr>
            <th scope="col">Iteration</th>
            <th scope="col">Thread ended</th>
            <th scope="col">Check</th>
            <th scope="col">Tokens</th>
            <th scope="col">Finished</th>
          </tr>
        </thead>
        <tbody>
          {its.map((it) => {
            const check = checkResult(it);
            return (
              <tr key={it.number}>
                <td>
                  <Link to={`/threads/${encodeURIComponent(it.thread)}`}>Iteration {it.number}</Link>
                </td>
                <td>{THREAD_STATE[it.outcome].label}</td>
                <td>
                  <span className={`badge badge-${check.passed ? "ok" : "warn"}`}>
                    <span className="dot" aria-hidden="true" />
                    {check.label}
                  </span>
                  {it.output.trim() !== "" && (
                    <details>
                      <summary className="small">Output</summary>
                      <pre className="mono small">{it.output}</pre>
                    </details>
                  )}
                </td>
                <td className="nowrap">{it.tokens.toLocaleString()}</td>
                <td className="nowrap">{ago(it.ended_at_unix)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </TableWrap>
  );
}

function StopLoopDialog({
  team,
  machine,
  id,
  open,
  onClose,
}: {
  team: string;
  machine: string;
  id: string;
  open: boolean;
  onClose: () => void;
}) {
  const { stop } = useLoopActions(team, machine, id);
  function close() {
    stop.reset();
    onClose();
  }
  return (
    <Dialog title="Stop the loop" open={open} onClose={close}>
      <p>Its running iteration is cancelled and no other starts. Its threads and its record stay.</p>
      {stop.error && <ErrorNote error={stop.error} what="the loop" />}
      <div className="dialog-foot">
        <button type="button" className="secondary" onClick={close}>
          Cancel
        </button>
        <button type="button" className="danger" disabled={stop.isPending} onClick={() => stop.mutate(undefined, { onSuccess: close })} data-autofocus>
          Stop
        </button>
      </div>
    </Dialog>
  );
}

interface Fields {
  prompt: string;
  exit: string;
  verify: string;
  max_iterations: number;
  token_budget: number;
  no_progress_after: number;
  carry_exit_output: boolean;
  mode: ThreadMode;
  workdir: string;
}

const START: Fields = {
  prompt: STARTING_PROMPT,
  exit: "",
  verify: "",
  max_iterations: 10,
  token_budget: 1_000_000,
  no_progress_after: 3,
  carry_exit_output: true,
  mode: "auto",
  workdir: "~",
};

const whole = (text: string) => Number(text.replace(NON_DIGIT, ""));
const within = (n: number, low: number, high: number) => Number.isInteger(n) && n >= low && n <= high;

function NewLoopForm({ team, machine, onDone }: { team: string; machine: string; onDone: () => void }) {
  const create = useCreateLoop(team, machine);
  const [f, setF] = useState(START);
  const [tried, setTried] = useState(false);
  const set = <K extends keyof Fields>(k: K, v: Fields[K]) => setF((old) => ({ ...old, [k]: v }));
  const problems = {
    prompt:
      (f.prompt.trim() === "" && "Say what every iteration should do.") ||
      ([...f.prompt].length > 20_000 && "At most 20,000 characters."),
    exit: f.exit.trim() === "" && "The command that ends the loop when it exits 0.",
    max_iterations: !within(f.max_iterations, 1, 100) && "1 to 100.",
    token_budget: !within(f.token_budget, 1, Number.MAX_SAFE_INTEGER) && "A whole number of tokens.",
    no_progress_after: !within(f.no_progress_after, 1, 100) && "1 to 100.",
    workdir: !isWorkdir(f.workdir) && WORKDIR_HINT,
  };
  function go(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (Object.values(problems).some(Boolean)) return;
    create.mutate(
      {
        prompt: f.prompt,
        exit: f.exit.trim(),
        ...(f.verify.trim() ? { verify: f.verify.trim() } : {}),
        max_iterations: f.max_iterations,
        token_budget: f.token_budget,
        no_progress_after: f.no_progress_after,
        carry_exit_output: f.carry_exit_output,
        mode: f.mode,
        workdir: f.workdir,
      },
      { onSuccess: onDone },
    );
  }
  return (
    <form onSubmit={go} noValidate aria-label="New loop" className="routine-form">
      <h3>New loop</h3>
      <Field
        label="Prompt"
        error={tried && problems.prompt}
        hint="Every iteration starts with this, unchanged. The starting prompt keeps the plan in PLAN.md; edit it freely."
      >
        <textarea rows={10} value={f.prompt} onChange={(e) => set("prompt", e.target.value)} />
      </Field>
      <div className="button-row">
        <button type="button" className="secondary small" onClick={() => set("prompt", STARTING_PROMPT)}>
          Use the starting prompt
        </button>
      </div>
      <div className="row">
        <Field label="Exit check" error={tried && problems.exit} hint="run after each iteration; exit 0 ends the loop, e.g. cargo test">
          <input className="mono" value={f.exit} onChange={(e) => set("exit", e.target.value)} />
        </Field>
        <Field label="Working directory" error={tried && problems.workdir}>
          <input className="mono" value={f.workdir} onChange={(e) => set("workdir", e.target.value)} />
        </Field>
        <Field label="Check inside each iteration (optional)" hint="a fast command the iteration retries itself">
          <input className="mono" value={f.verify} onChange={(e) => set("verify", e.target.value)} />
        </Field>
      </div>
      <div className="row">
        <Field label="Most iterations" error={tried && problems.max_iterations}>
          <input inputMode="numeric" value={String(f.max_iterations)} onChange={(e) => set("max_iterations", whole(e.target.value))} />
        </Field>
        <Field label="Token budget, all iterations" error={tried && problems.token_budget}>
          <input inputMode="numeric" value={String(f.token_budget)} onChange={(e) => set("token_budget", whole(e.target.value))} />
        </Field>
        <Field
          label="Stop after unchanged iterations"
          error={tried && problems.no_progress_after}
          hint="this many in a row that leave the files as they were"
        >
          <input inputMode="numeric" value={String(f.no_progress_after)} onChange={(e) => set("no_progress_after", whole(e.target.value))} />
        </Field>
        <Field
          label="Mode"
          hint={f.mode === "auto" ? "Work inside the machine runs; anything leaving it asks first." : "Every change asks first, except reads and task updates."}
        >
          <select value={f.mode} onChange={(e) => set("mode", e.target.value as ThreadMode)}>
            <option value="auto">auto</option>
            <option value="ask">ask</option>
          </select>
        </Field>
      </div>
      <label className="inline-form small">
        <input type="checkbox" checked={f.carry_exit_output} onChange={(e) => set("carry_exit_output", e.target.checked)} />{" "}
        Tell each iteration how the last check went
      </label>
      <p className="dim small">Iterations act as you, with your access and approvals. While one waits for an approval, the loop waits too.</p>
      {create.error && <ErrorNote error={create.error} what="the loop" />}
      <div className="button-row">
        <button type="button" className="secondary" onClick={onDone}>
          Cancel
        </button>
        <button type="submit" disabled={create.isPending}>
          {create.isPending ? "Starting…" : "Start loop"}
        </button>
      </div>
    </form>
  );
}
