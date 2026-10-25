import { KeyRound } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { Link } from "react-router";
import { Copy } from "../components/Copy";
import { ErrorNote } from "../components/ErrorNote";
import { ago, timestamp } from "../format";
import { useCertificates } from "../queries";
import { TableWrap } from "../components/TableWrap";

/** There are no long-lived keys to list, by design: each connection gets a
 * five-minute certificate for one machine. This page shows those certificates. */
export function SshKeys() {
  const certs = useCertificates();
  const now = Date.now() / 1000;
  return (
    <ConsolePage title="SSH keys" area="Account" icon={KeyRound} description="Short-lived access to the machines you use.">
      <section className="card" aria-labelledby="how">
        <h2 id="how">How SSH works here</h2>
        <p>
          You don't upload keys. When you connect, the Hearth CLI asks this control plane to sign your local key for
          that one machine, valid for five minutes. Removing your access stops new certificates at once.
        </p>
        <p>Set up a computer once:</p>
        <Copy value={`hearth login --server ${window.location.origin}`} label="login command" />
        <Copy value="hearth config ssh --install" label="ssh config command" />
      </section>

      <section className="card" aria-labelledby="certs">
        <h2 id="certs">Certificates issued to you</h2>
        {certs.error && <ErrorNote error={certs.error} what="your certificates" />}
        {certs.data?.length === 0 && <p className="dim">None yet. One is issued each time you connect to a machine.</p>}
        {certs.data && certs.data.length > 0 && (
          <TableWrap label="Certificates">
            <table>
              <thead>
                <tr>
                  <th scope="col">Machine</th>
                  <th scope="col">Issued</th>
                  <th scope="col">Status</th>
                  <th scope="col">Your key</th>
                  <th scope="col">Serial</th>
                </tr>
              </thead>
              <tbody>
                {certs.data.map((c) => {
                  const valid = c.valid_after_unix <= now && now < c.valid_before_unix;
                  return (
                    <tr key={c.serial}>
                      <td>
                        {c.team && c.machine ? (
                          <Link
                            to={`/machines/${encodeURIComponent(c.team)}/${encodeURIComponent(c.machine)}`}
                            className="mono"
                          >
                            {c.team}/{c.machine}
                          </Link>
                        ) : (
                          <span className="dim mono" title="The machine has been deleted">
                            {c.principal}
                          </span>
                        )}
                      </td>
                      <td className="nowrap" title={timestamp(c.issued_at_unix)}>
                        {ago(c.issued_at_unix)}
                      </td>
                      <td className="nowrap" title={`valid ${timestamp(c.valid_after_unix)} to ${timestamp(c.valid_before_unix)}`}>
                        <span className={valid ? "outcome-ok" : "dim"}>{valid ? "valid" : "expired"}</span>
                      </td>
                      <td className="mono small">{c.key_fingerprint}</td>
                      <td className="mono small">{c.serial}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </TableWrap>
        )}
      </section>
    </ConsolePage>
  );
}
