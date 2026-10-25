import { ShieldCheck } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { ErrorNote } from "../components/ErrorNote";
import { ago, clientName, timestamp } from "../format";
import { useMe, useSessionActions, useSessions } from "../queries";
import { TableWrap } from "../components/TableWrap";

/** Who you are to this control plane, and every session signed in as you. */
export function Security() {
  const me = useMe();
  const sessions = useSessions();
  const { revoke, revokeOthers } = useSessionActions();
  const user = me.data?.user;
  const others = sessions.data?.filter((s) => !s.current).length ?? 0;

  return (
    <ConsolePage title="Security" area="Account" icon={ShieldCheck} description="Your identity, signed-in devices and active sessions.">
      {user && (
        <section className="card" aria-labelledby="identity">
          <h2 id="identity">Your identity</h2>
          <dl className="facts">
            <dt>Name</dt>
            <dd>{user.display_name ?? "—"}</dd>
            <dt>Email</dt>
            <dd className="mono">{user.email ?? "—"}</dd>
            <dt>Signed in through</dt>
            <dd className="mono">{user.issuer}</dd>
            <dt>Instance admin</dt>
            <dd>{user.instance_admin ? "Yes" : "No"}</dd>
          </dl>
          <p className="dim small">
            Your name, email and password live with your organisation's identity provider; change them there.
          </p>
        </section>
      )}

      <section className="card" aria-labelledby="sessions">
        <div className="card-head">
          <h2 id="sessions">Sessions</h2>
          {others > 0 && (
            <button type="button" className="secondary" disabled={revokeOthers.isPending} onClick={() => revokeOthers.mutate()}>
              {revokeOthers.isPending ? "Signing out…" : "Sign out everywhere else"}
            </button>
          )}
        </div>
        <p className="dim">Browsers and the Hearth CLI each hold a session. Signing one out takes effect at once.</p>
        {revokeOthers.data && (
          <p role="status">
            Signed out {revokeOthers.data.revoked} other session{revokeOthers.data.revoked === 1 ? "" : "s"}.
          </p>
        )}
        {sessions.error && <ErrorNote error={sessions.error} what="your sessions" />}
        {revoke.error && <ErrorNote error={revoke.error} what="that session" />}
        {revokeOthers.error && <ErrorNote error={revokeOthers.error} what="your other sessions" />}
        {sessions.data && (
          <TableWrap label="Sessions">
            <table>
              <thead>
                <tr>
                  <th scope="col">Client</th>
                  <th scope="col">Signed in</th>
                  <th scope="col">Expires</th>
                  <th scope="col">
                    <span className="visually-hidden">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {sessions.data.map((s) => (
                  <tr key={s.id}>
                    <td title={s.user_agent ?? undefined}>
                      {clientName(s.user_agent)} {s.current && <span className="tag">this browser</span>}
                      <div className="dim small">{s.kind === "web" ? "browser session" : "CLI session"}</div>
                    </td>
                    <td className="nowrap" title={timestamp(s.created_at_unix)}>
                      {ago(s.created_at_unix)}
                    </td>
                    <td className="nowrap" title={timestamp(s.expires_at_unix)}>
                      {ago(s.expires_at_unix)}
                    </td>
                    <td className="actions">
                      {!s.current && (
                        <button
                          type="button"
                          className="secondary"
                          disabled={revoke.isPending}
                          onClick={() => revoke.mutate(s.id)}
                          aria-label={`Sign out ${clientName(s.user_agent)} session from ${ago(s.created_at_unix)}`}
                        >
                          Sign out
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </TableWrap>
        )}
      </section>
    </ConsolePage>
  );
}
