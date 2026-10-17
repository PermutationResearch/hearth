import { Copy } from "../components/Copy";
import { sshHost, vscodeUrl } from "../format";

/** How to reach the machine. Every path uses a fresh 5-minute certificate
 * from the control plane, so there is no key to copy anywhere. */
export function ConnectPanel({ team, name }: { team: string; name: string }) {
  return (
    <section aria-labelledby="connect" className="card">
      <h2 id="connect">Connect</h2>
      <p>With the Hearth CLI signed in to this control plane:</p>
      <Copy value={`hearth ssh ${team}/${name}`} label="hearth ssh command" />
      <p>
        For plain <code>ssh</code>, <code>scp</code> and editors, install the ssh config once:
      </p>
      <Copy value="hearth config ssh --install" label="ssh config command" />
      <Copy value={`ssh ${sshHost(team, name)}`} label="ssh command" />
      <p>
        <a className="button secondary" href={vscodeUrl(team, name)}>
          Open in VS Code
        </a>{" "}
        <span className="dim small">needs the Remote-SSH extension and the ssh config above</span>
      </p>
    </section>
  );
}
