import { ErrorNote } from "../components/ErrorNote";
import { useMachineActions } from "../queries";
import { can } from "../roles";
import type { Machine } from "../types";

/** Start or stop, for editors and owners. Starting waits for the guest to boot. */
export function PowerButton({ team, machine }: { team: string; machine: Machine }) {
  const actions = useMachineActions(team, machine.name);
  const busy = actions.start.isPending || actions.stop.isPending;
  const error = actions.start.error ?? actions.stop.error;
  if (machine.state === "running" && can(machine.my_role, "stop")) {
    return (
      <>
        <button type="button" className="secondary" disabled={busy} onClick={() => actions.stop.mutate()}>
          {actions.stop.isPending ? "Stopping…" : "Stop"}
        </button>
        {error && <ErrorNote error={error} what={machine.name} />}
      </>
    );
  }
  if (machine.state === "stopped" && can(machine.my_role, "start")) {
    return (
      <>
        <button type="button" disabled={busy} onClick={() => actions.start.mutate()}>
          {actions.start.isPending ? "Starting…" : "Start"}
        </button>
        {error && <ErrorNote error={error} what={machine.name} />}
      </>
    );
  }
  return null;
}
