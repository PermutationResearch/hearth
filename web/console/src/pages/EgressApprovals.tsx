import { Check } from "lucide-react";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { ago } from "../format";
import { useDecideAllow, useEgressAllow, useRemoveAllowed } from "../queries";

/** The operator's half of guest egress: names people asked for after a machine
 * was refused them, and those already allowed. Allowing applies to every machine
 * on that host. Removing refuses new requests and closes open connections as
 * soon as the host has the new list. Shown only once there is something here. */
export function EgressApprovals() {
  const overview = useEgressAllow(true);
  const decide = useDecideAllow();
  const remove = useRemoveAllowed();
  const pending = overview.data?.pending ?? [];
  const allowed = overview.data?.allowed ?? [];
  if (!overview.error && pending.length === 0 && allowed.length === 0) return null;
  const notYet = (decide.data?.state === "allowed" && !decide.data.applied) || (remove.data && !remove.data.applied);
  return (
    <section aria-labelledby="egress-approvals" className="card">
      <h2 id="egress-approvals">
        <Check size={18} strokeWidth={STROKE} aria-hidden="true" /> Outbound names
      </h2>
      <p className="dim">
        Names people asked to reach after a machine was refused them. Allowing one applies to every machine on that
        host. Names in <code>/etc/hearth/egress.toml</code> are not listed here.
      </p>
      {overview.error && <ErrorNote error={overview.error} what="outbound names" />}
      {decide.error && <ErrorNote error={decide.error} what="deciding that name" />}
      {remove.error && <ErrorNote error={remove.error} what="removing that name" />}
      {notYet && (
        <p role="status" className="small">
          Saved, but its host does not have the new list yet. It is sent again every minute.
        </p>
      )}
      {pending.length > 0 && (
        <div className="table-wrap">
          <table aria-label="Names waiting for a decision">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Asked for</th>
                <th scope="col">Asked by</th>
                <th scope="col">When</th>
                <th scope="col">
                  <span className="visually-hidden">Decide</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {pending.map((ask) => (
                <tr key={ask.id}>
                  <td className="mono">{ask.name}</td>
                  <td>
                    {ask.team}/{ask.machine ?? "(deleted)"} on {ask.host}
                  </td>
                  <td>{ask.requested_by ?? "—"}</td>
                  <td>{ago(ask.requested_at_unix)}</td>
                  <td>
                    <button
                      type="button"
                      disabled={decide.isPending}
                      onClick={() => decide.mutate({ id: ask.id, allow: true })}
                      aria-label={`Allow ${ask.name} on ${ask.host}`}
                    >
                      Allow
                    </button>{" "}
                    <button
                      type="button"
                      className="secondary"
                      disabled={decide.isPending}
                      onClick={() => decide.mutate({ id: ask.id, allow: false })}
                      aria-label={`Refuse ${ask.name}`}
                    >
                      Refuse
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {allowed.length > 0 && (
        <div className="table-wrap">
          <table aria-label="Names allowed">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Host</th>
                <th scope="col">Allowed by</th>
                <th scope="col">When</th>
                <th scope="col">
                  <span className="visually-hidden">Remove</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {allowed.map((name) => (
                <tr key={`${name.host_id}-${name.name}`}>
                  <td className="mono">{name.name}</td>
                  <td>{name.host}</td>
                  <td>{name.approved_by ?? "—"}</td>
                  <td>{ago(name.approved_at_unix)}</td>
                  <td>
                    <button
                      type="button"
                      className="secondary"
                      disabled={remove.isPending}
                      onClick={() => remove.mutate({ host_id: name.host_id, name: name.name })}
                      aria-label={`Remove ${name.name} from ${name.host}`}
                    >
                      Remove
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
