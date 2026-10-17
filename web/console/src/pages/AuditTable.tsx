import { ago, timestamp } from "../format";
import type { AuditRow } from "../types";
import { TableWrap } from "../components/TableWrap";

/** Audit rows as a table; `showMachine` adds the machine column and
 * `showDetail` the row's recorded detail (reasons for denials, for example). */
export function AuditTable({
  rows,
  showMachine,
  showDetail,
}: {
  rows: AuditRow[];
  showMachine?: boolean;
  showDetail?: boolean;
}) {
  return (
    <TableWrap label="Audit rows">
      <table>
        <thead>
          <tr>
            <th scope="col">When</th>
            <th scope="col">Who</th>
            <th scope="col">Action</th>
            {showMachine && <th scope="col">Machine</th>}
            <th scope="col">Outcome</th>
            {showDetail && <th scope="col">Detail</th>}
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.id}>
              <td className="nowrap">
                <time dateTime={new Date(r.at_unix * 1000).toISOString()} title={timestamp(r.at_unix)}>
                  {ago(r.at_unix)}
                </time>
              </td>
              <td>{r.actor_email ?? r.actor_kind}</td>
              <td className="mono">{r.action}</td>
              {showMachine && <td className="mono">{r.machine ?? "—"}</td>}
              <td>
                <span className={`outcome outcome-${r.outcome}`}>{r.outcome}</span>
              </td>
              {showDetail && <td className="mono small detail">{detailText(r.detail)}</td>}
            </tr>
          ))}
        </tbody>
      </table>
    </TableWrap>
  );
}

/** The detail object as compact `key: value` text; empty when there is none. */
export function detailText(detail: unknown): string {
  if (detail === null || detail === undefined) return "";
  if (typeof detail !== "object") return String(detail);
  return Object.entries(detail as Record<string, unknown>)
    .map(([k, v]) => `${k}: ${typeof v === "string" ? v : JSON.stringify(v)}`)
    .join(", ");
}
