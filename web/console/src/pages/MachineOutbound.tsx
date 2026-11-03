import { ArrowUpRight } from "lucide-react";
import { useState } from "react";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { ago, bytes } from "../format";
import { useOutbound } from "../queries";
import type { Machine, OutboundRequest } from "../types";

/** Why a request was refused, in words. A reason this list does not know is
 * shown as the host logged it. */
const REASONS: Record<string, string> = {
  allowlist: "Not on the allowlist",
  port: "Port not allowed",
  private_range: "Private address",
  bytes: "Over the minute's budget",
  tunnels: "Too many open connections",
  busy: "Too many connections",
  dns_rate: "Too many lookups",
  unresolvable: "Name does not resolve",
  malformed: "Could not be read",
  upstream: "Resolver did not answer",
};

function outcome(row: OutboundRequest): string {
  if (row.denied) return REASONS[row.denied] ?? row.denied;
  return row.kind === "dns" ? `Answered (${row.status})` : `Allowed (${row.status})`;
}

/** What the machine asked for through its host's proxy. Refusals first, because
 * those are what a person comes here for; shown only once there is something
 * to show, so a host without egress adds nothing to the page. */
export function MachineOutbound({ team, m }: { team: string; m: Machine }) {
  const [everything, setEverything] = useState(false);
  const refused = useOutbound(team, m.name, false);
  const all = useOutbound(team, m.name, true);
  const shown = everything ? all : refused;
  const error = refused.error ?? all.error;
  if (!error && !all.data?.length) return null;
  return (
    <section aria-labelledby="outbound" className="card">
      <h2 id="outbound">
        <ArrowUpRight size={18} strokeWidth={STROKE} aria-hidden="true" /> Recent outbound
      </h2>
      <p className="dim">
        What {m.name} asked for through its host's proxy. TLS passes through untouched, so this shows names, never
        addresses inside a site. An operator allows a name in <code>/etc/hearth/egress.toml</code>.
      </p>
      <label className="small">
        <input type="checkbox" checked={everything} onChange={(event) => setEverything(event.target.checked)} /> Show
        everything, not only refusals
      </label>
      {error && <ErrorNote error={error} what={`${m.name}'s outbound requests`} />}
      {shown.data && shown.data.length === 0 && <p className="dim">Nothing was refused recently.</p>}
      {shown.data && shown.data.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Port</th>
                <th scope="col">Outcome</th>
                <th scope="col">Sent / received</th>
                <th scope="col">When</th>
              </tr>
            </thead>
            <tbody>
              {shown.data.map((row, index) => (
                <tr key={`${row.at_unix}-${index}`}>
                  <td className="mono">{row.host}</td>
                  <td className="mono">{row.kind === "dns" ? "DNS" : row.port}</td>
                  <td>{outcome(row)}</td>
                  <td>{row.kind === "dns" ? "—" : `${bytes(row.bytes_up)} / ${bytes(row.bytes_down)}`}</td>
                  <td>{ago(row.at_unix)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
