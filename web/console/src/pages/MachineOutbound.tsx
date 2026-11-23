import { ArrowUpRight } from "lucide-react";
import { useState } from "react";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { ago, bytes } from "../format";
import { useAskToAllow, useOutbound } from "../queries";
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
  revoked: "Closed when its name was removed",
  malformed: "Could not be read",
  upstream: "Resolver did not answer",
};

function outcome(row: OutboundRequest): string {
  if (row.denied) return REASONS[row.denied] ?? row.denied;
  return row.kind === "dns" ? `Answered (${row.status})` : `Allowed (${row.status})`;
}

/** Where a refused name stands, and the way to ask about it. */
function AskCell({
  state,
  host,
  busy,
  onAsk,
}: {
  state: "pending" | "allowed" | "refused" | undefined;
  host: string;
  busy: boolean;
  onAsk: () => void;
}) {
  if (state === "pending") return <span className="dim small">Asked</span>;
  if (state === "allowed") return <span className="dim small">Allowed since</span>;
  return (
    <button type="button" className="secondary" disabled={busy} onClick={onAsk} aria-label={`Ask to allow ${host}`}>
      {state === "refused" ? "Ask again" : "Ask to allow"}
    </button>
  );
}

/** What the machine asked for through its host's proxy. Refusals first, because
 * those are what a person comes here for; shown only once there is something
 * to show, so a host without egress adds nothing to the page. */
export function MachineOutbound({ team, m }: { team: string; m: Machine }) {
  const [everything, setEverything] = useState(false);
  const refused = useOutbound(team, m.name, false);
  const all = useOutbound(team, m.name, true);
  const shown = (everything ? all : refused).data;
  const ask = useAskToAllow(team, m.name);
  const error = refused.error ?? all.error;
  if (!error && !all.data?.requests.length) return null;
  const rows = shown?.requests;
  return (
    <section aria-labelledby="outbound" className="card">
      <h2 id="outbound">
        <ArrowUpRight size={18} strokeWidth={STROKE} aria-hidden="true" /> Recent outbound
      </h2>
      <p className="dim">
        What {m.name} asked for through its host's proxy. TLS passes through untouched, so this shows names, never
        addresses inside a site. An instance admin decides whether a refused name is allowed.
      </p>
      <label className="small">
        <input type="checkbox" checked={everything} onChange={(event) => setEverything(event.target.checked)} /> Show
        everything, not only refusals
      </label>
      {error && <ErrorNote error={error} what={`${m.name}'s outbound requests`} />}
      {ask.error && <ErrorNote error={ask.error} what="asking to allow that name" />}
      {rows && rows.length === 0 && <p className="dim">Nothing was refused recently.</p>}
      {rows && rows.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Port</th>
                <th scope="col">Outcome</th>
                <th scope="col">Sent / received</th>
                <th scope="col">When</th>
                <th scope="col">
                  <span className="visually-hidden">Ask</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row, index) => (
                <tr key={`${row.at_unix}-${index}`}>
                  <td className="mono">{row.host}</td>
                  <td className="mono">{row.kind === "dns" ? "DNS" : row.port}</td>
                  <td>{outcome(row)}</td>
                  <td>{row.kind === "dns" ? "—" : `${bytes(row.bytes_up)} / ${bytes(row.bytes_down)}`}</td>
                  <td>{ago(row.at_unix)}</td>
                  <td>
                    {row.denied === "allowlist" && (
                      <AskCell
                        state={shown?.allow_states[row.host.toLowerCase()]}
                        host={row.host}
                        busy={ask.isPending}
                        onAsk={() => ask.mutate(row.host)}
                      />
                    )}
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
