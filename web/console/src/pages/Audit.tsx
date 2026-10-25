import { ScrollText } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { useState } from "react";
import { useParams, useSearchParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { useAuditLog, useMachines, useMe } from "../queries";
import type { AuditFilter } from "../types";
import { AuditTable } from "./AuditTable";
import { Field } from "../components/Field";

const OUTCOMES = ["", "ok", "denied", "failed"] as const;

/** The team's audit log, newest first; team admins only (the server's rule).
 * Filters live in the address, so a filtered view can be linked to. */
export function Audit() {
  const { team = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const filter: AuditFilter = {
    machine: params.get("machine") ?? "",
    actor: params.get("actor") ?? "",
    outcome: (OUTCOMES as readonly string[]).includes(params.get("outcome") ?? "")
      ? (params.get("outcome") as AuditFilter["outcome"])
      : "",
  };
  const me = useMe();
  const log = useAuditLog(team, filter);
  const machines = useMachines(team);
  const name = me.data?.teams.find((t) => t.slug === team)?.name ?? team;
  const rows = log.data?.pages.flatMap((p) => p.rows) ?? [];
  const filtered = Boolean(filter.machine || filter.actor || filter.outcome);

  return (
    <ConsolePage title="Audit log" description="Actions, changes and decisions across your team." icon={ScrollText} area={name}>
      <Filters
        key={params.toString()}
        initial={filter}
        machines={machines.data?.map((m) => m.name) ?? []}
        onApply={(f) => {
          const next = new URLSearchParams();
          for (const [k, v] of Object.entries(f)) if (v && String(v).trim()) next.set(k, String(v).trim());
          setParams(next);
        }}
      />
      {log.error && <ErrorNote error={log.error} what={`the audit log of ${team}`} />}
      {log.isPending && <p role="status">Loading…</p>}
      {log.data && rows.length === 0 && (
        <p className="dim">{filtered ? "No rows match these filters." : "Nothing recorded yet."}</p>
      )}
      {rows.length > 0 && <AuditTable rows={rows} showMachine showDetail />}
      {log.hasNextPage && (
        <p className="more">
          <button type="button" className="secondary" disabled={log.isFetchingNextPage} onClick={() => log.fetchNextPage()}>
            {log.isFetchingNextPage ? "Loading…" : "Load older"}
          </button>
        </p>
      )}
      {log.data && !log.hasNextPage && rows.length > 0 && <p className="dim small">That's the beginning of the log.</p>}
    </ConsolePage>
  );
}

function Filters({
  initial,
  machines,
  onApply,
}: {
  initial: AuditFilter;
  machines: string[];
  onApply: (f: AuditFilter) => void;
}) {
  const [f, setF] = useState(initial);
  return (
    <form
      className="filters"
      role="search"
      aria-label="Filter the audit log"
      onSubmit={(e) => {
        e.preventDefault();
        onApply(f);
      }}
    >
      <Field label="Machine">
        <input
          list="audit-machines"
          value={f.machine}
          onChange={(e) => setF({ ...f, machine: e.target.value })}
          className="mono"
          autoComplete="off"
          spellCheck={false}
        />
      </Field>
      <datalist id="audit-machines">
        {machines.map((m) => (
          <option key={m} value={m} />
        ))}
      </datalist>
      <Field label="Person (email)">
        <input type="email" value={f.actor} onChange={(e) => setF({ ...f, actor: e.target.value })} autoComplete="off" />
      </Field>
      <Field label="Outcome">
        <select value={f.outcome} onChange={(e) => setF({ ...f, outcome: e.target.value as AuditFilter["outcome"] })}>
          {OUTCOMES.map((o) => (
            <option key={o} value={o}>
              {o || "any"}
            </option>
          ))}
        </select>
      </Field>
      <div className="filter-actions">
        <button type="submit">Filter</button>
        <button
          type="button"
          className="secondary"
          onClick={() => {
            setF({ machine: "", actor: "", outcome: "" });
            onApply({});
          }}
        >
          Clear
        </button>
      </div>
    </form>
  );
}
