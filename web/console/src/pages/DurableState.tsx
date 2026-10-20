import { ErrorNote } from "../components/ErrorNote";
import { useDurable, useDurableActions } from "../queries";
import type { DurableRef } from "../types";

function seen(r: DurableRef): string {
  if (!r.observed) return "Not checked yet";
  if (r.observed === "missing") return "Missing (or not visible to its owner)";
  if (r.observed === "file") {
    const size = r.size_bytes === null ? "" : ` · ${r.size_bytes.toLocaleString()} bytes`;
    const sum = r.sha256 ? ` · sha256 ${r.sha256.slice(0, 12)}…` : "";
    return `File${size}${sum}`;
  }
  return r.observed === "directory" ? "Directory" : "Present";
}

/** Where durable state lives on this machine (pi-durable): references only,
 * never contents. A check logs in as the reference's owner. */
export function DurableState({ team, name, me }: { team: string; name: string; me: string | null }) {
  const state = useDurable(team, name);
  const { check, remove } = useDurableActions(team, name);
  const refs = state.data?.references ?? [];
  const worktrees = state.data?.worktrees ?? [];
  return (
    <section aria-labelledby="durable" className="card">
      <h2 id="durable">Durable state</h2>
      <p className="dim small">References to work kept on this machine's disk; its files never leave the machine.</p>
      {state.error && <ErrorNote error={state.error} what="durable state" />}
      {check.error && <ErrorNote error={check.error} what="the check" />}
      {state.data && refs.length === 0 && worktrees.length === 0 && <p className="dim">Nothing recorded yet.</p>}
      {refs.length > 0 && (
        <ul className="durable-list">
          {refs.map((r) => (
            <li key={r.id}>
              <div>
                <span className="mono">{r.path}</span> <span className="dim small">{r.kind}</span>
                {r.label && <> · {r.label}</>}
              </div>
              <div className="dim small">
                {r.owner} · {seen(r)}
              </div>
              {me === r.owner && (
                <div className="button-row">
                  <button type="button" className="secondary" disabled={check.isPending} onClick={() => check.mutate(r.id)}>
                    Check
                  </button>
                  <button type="button" className="secondary" disabled={remove.isPending} onClick={() => remove.mutate(r.id)}>
                    Forget
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
      {worktrees.length > 0 && (
        <>
          <h3>Thread worktrees</h3>
          <ul className="durable-list">
            {worktrees.map((w) => (
              <li key={w.worktree}>
                <span className="mono">{w.path}</span>{" "}
                <span className="dim small">
                  {w.branch} · {w.owner}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}
