import { History } from "lucide-react";
import { useState } from "react";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { ago } from "../format";
import { useCheckpoints, useRestore, useRestorePreview } from "../queries";
import type { Machine, MachineCheckpoint, MachineRecovery, RestorePreview } from "../types";

/** The most outside effects a restore lists (the server's cap). */
const LISTED = 100;

/** Owner-only: the machine's checkpoints, and restoring its disk to one. A
 * restore keeps the disk it replaces as a checkpoint too, so it can be undone
 * (docs/plans/undoable-restore.md). */
export function MachineCheckpoints({ team, m }: { team: string; m: Machine }) {
  const checkpoints = useCheckpoints(team, m.name, true);
  const [chosen, setChosen] = useState<MachineCheckpoint | null>(null);
  const [done, setDone] = useState<MachineRecovery["restored"]>(null);
  const live = checkpoints.data?.filter((c) => c.standing === "live") ?? [];
  const before = done ? live.find((c) => c.id === done.before) : undefined;
  return (
    <section aria-labelledby="checkpoints" className="card">
      <h2 id="checkpoints">
        <History size={18} strokeWidth={STROKE} aria-hidden="true" /> Checkpoints
      </h2>
      <details className="section-note">
        <summary>
          Each turn saves {m.name}'s disk first; restoring puts it back, and can be undone.{" "}
          <span className="learn-more">Learn more</span>
        </summary>
        <p>
          Each turn snapshots {m.name}'s disk before it starts. Restoring stops the machine and puts its disk back as
          it was then. The disk it replaces is kept as a checkpoint, so a restore can be undone. A restore never undoes
          what reached outside the machine.
        </p>
      </details>
      {done && (
        <div role="status" className="restore-done">
          <span>
            Restored.{" "}
            {done.outside_effects.length === 0
              ? `Nothing after that checkpoint reached outside ${m.name}.`
              : `${effectCount(done.outside_effects_total, done.outside_effects.length)} after that checkpoint may have reached outside ${m.name}; the restore did not undo them.`}
          </span>
          <button type="button" className="secondary" disabled={!before} onClick={() => before && setChosen(before)}>
            Undo restore…
          </button>
        </div>
      )}
      {checkpoints.error && <ErrorNote error={checkpoints.error} what={`${m.name}'s checkpoints`} />}
      {checkpoints.isPending && <p role="status">Loading…</p>}
      {checkpoints.data && live.length === 0 && (
        <p className="dim">
          No checkpoints to restore. Turns take one when the operator keeps them (<span className="mono">[checkpoints]</span>{" "}
          in control.toml).
        </p>
      )}
      {live.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Taken</th>
                <th scope="col">Before</th>
                <th scope="col">
                  <span className="visually-hidden">Restore</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {live.map((c) => (
                <tr key={c.id}>
                  <td>{ago(c.at)}</td>
                  <td>
                    <Describe c={c} />
                  </td>
                  <td>
                    <button type="button" className="secondary" onClick={() => setChosen(c)} aria-label={`Restore to ${label(c)}`}>
                      Restore…
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Dialog open={chosen !== null} onClose={() => setChosen(null)} title={`Restore ${m.name}`}>
        {chosen && (
          <RestoreForm
            team={team}
            m={m}
            c={chosen}
            onClose={() => setChosen(null)}
            onRestored={(r) => {
              setDone(r.restored);
              setChosen(null);
            }}
          />
        )}
      </Dialog>
    </section>
  );
}

function label(c: MachineCheckpoint): string {
  if (c.kind === "pre_restore") return "the disk a restore replaced";
  return c.message ? `before “${c.message}”` : "the start of a turn";
}

function Describe({ c }: { c: MachineCheckpoint }) {
  return (
    <span>
      {c.kind === "pre_restore" ? (
        "The disk a restore replaced"
      ) : c.message ? (
        <>
          Before <q>{c.message}</q>
        </>
      ) : (
        "Before a turn"
      )}{" "}
      <span className="dim small">
        in {c.thread_title}
        {c.consistency === "crash" ? ", taken while it ran" : ""}
      </span>
    </span>
  );
}

function RestoreForm({ team, m, c, onClose, onRestored }: {
  team: string;
  m: Machine;
  c: MachineCheckpoint;
  onClose: () => void;
  onRestored: (r: MachineRecovery) => void;
}) {
  const preview = useRestorePreview(team, m.name, c.id);
  const restore = useRestore(team, m.name);
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (preview.data) restore.mutate(c.id, { onSuccess: onRestored });
      }}
    >
      <p>
        {m.name} stops, and its disk goes back to how it was {ago(c.at)}, {label(c)}. The current disk is kept as a
        checkpoint, so you can undo this.
      </p>
      {preview.isPending && <p role="status">Checking what came after it…</p>}
      {preview.error && <ErrorNote error={preview.error} what={m.name} />}
      {preview.data && <Effects preview={preview.data} name={m.name} />}
      {restore.error && <ErrorNote error={restore.error} what={m.name} />}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" className="danger" disabled={!preview.data || restore.isPending} data-autofocus>
          {restore.isPending ? "Restoring…" : "Restore"}
        </button>
      </footer>
    </form>
  );
}

function effectCount(total: number | undefined, shown: number): string {
  if (total !== undefined) return count(total, "call");
  return shown >= LISTED ? `${LISTED} or more calls` : count(shown, "call");
}

function Effects({ preview, name }: { preview: RestorePreview; name: string }) {
  const n = preview.outside_effects.length;
  const total = preview.outside_effects_total;
  return (
    <>
      {n === 0 ? (
        <p>Nothing after it reached outside {name}.</p>
      ) : (
        <>
          <p>
            <strong>Not undone:</strong> {n === 1 && (total ?? n) === 1 ? "this call" : `these ${effectCount(total, n)}`}{" "}
            may have reached outside {name}. Check what {n === 1 ? "it" : "they"} did yourself.
          </p>
          {total !== undefined && total > n && <p>Showing {n} of {total} calls.</p>}
          <ul className="restore-effects" aria-label="Not undone by this restore">
            {preview.outside_effects.map((e) => (
              <li key={`${e.thread}/${e.call_id}`}>
                <span className="dim small">{e.tool}</span> <span className="mono">{e.summary}</span>{" "}
                <span className="dim small">
                  {ago(e.at)}
                  {e.state ? `, ${e.state}` : ""}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
      {preview.undone_calls > 0 && (
        <p className="dim">The restore undoes {count(preview.undone_calls, "file change")} made after it.</p>
      )}
    </>
  );
}

function count(n: number, thing: string): string {
  return `${n} ${thing}${n === 1 ? "" : "s"}`;
}
