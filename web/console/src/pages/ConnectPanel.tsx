import { Copy } from "../components/Copy";
import { sshHost, vscodeUrl } from "../format";
import { useMe } from "../queries";

/** How to reach the machine. Every path uses a fresh 5-minute certificate
 * from the control plane, so there is no key to copy anywhere. */
export function ConnectPanel({ team, name }: { team: string; name: string }) {
  const login = useMe().data?.login;
  return (
    <section aria-labelledby="connect" className="card">
      <h2 id="connect">Connect</h2>
      <details className="section-note">
        <summary>
          With the Hearth CLI signed in here. You log in as {login ? <code>{login}</code> : "yourself"}, not root.{" "}
          <span className="learn-more">Learn more</span>
        </summary>
        <p>Guest accounts cannot elevate privileges; root work is limited to fixed, audited host helpers.</p>
      </details>
      <Copy value={`hearth ssh ${team}/${name}`} label="hearth ssh command" />
      <p>
        For plain <code>ssh</code>, <code>scp</code> and editors, install the ssh config once:
      </p>
      <Copy value="hearth config ssh --install" label="ssh config command" />
      <Copy value={`ssh ${sshHost(team, name)}`} label="ssh command" />
      <p>
        <a className="button secondary" href={vscodeUrl(team, name, login)}>
          Open in VS Code
        </a>{" "}
        <span className="dim small">needs the Remote-SSH extension and the ssh config above</span>
      </p>
    </section>
  );
}
