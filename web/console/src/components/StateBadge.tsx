import { stateBadge } from "../format";
import type { Machine } from "../types";

export function StateBadge({ machine }: { machine: Pick<Machine, "state" | "last_stop"> }) {
  const b = stateBadge(machine);
  return (
    <span className={`badge badge-${b.tone}`} title={b.note}>
      <span className="dot" aria-hidden="true" />
      {b.label}
    </span>
  );
}
