import { ArrowUpRight, Globe } from "lucide-react";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { fromNow } from "../format";
import { useRevokeRoute, useRoutes } from "../queries";
import type { Machine } from "../types";

/** The machine's published apps (`publish_port`): servers anyone with the name can
 * reach, with no sign-in. Shown only while there are some. The server decides who
 * may unpublish. */
export function MachineRoutes({ team, m, canRevoke }: { team: string; m: Machine; canRevoke: boolean }) {
  const routes = useRoutes(team, m.name);
  const revoke = useRevokeRoute(team, m.name);
  if (!routes.error && !routes.data?.length) return null;
  return (
    <section aria-labelledby="routes" className="card">
      <h2 id="routes">
        <Globe size={18} strokeWidth={STROKE} aria-hidden="true" /> Published apps
      </h2>
      <p className="dim">
        These are on the public internet with no Hearth sign-in. Whatever the server on {m.name} shows, anyone with the
        name or link can see. Hearth does not scan or protect them.
      </p>
      {routes.error && <ErrorNote error={routes.error} what={`${m.name}'s published apps`} />}
      {revoke.error && <ErrorNote error={revoke.error} what="unpublishing the app" />}
      {routes.data && routes.data.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Port</th>
                <th scope="col">Who can reach it</th>
                <th scope="col">Ends</th>
                <th scope="col">
                  <span className="visually-hidden">Unpublish</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {routes.data.map((route) => (
                <tr key={route.id}>
                  <td>
                    {route.url && route.visibility === "public" ? (
                      <a href={route.url} target="_blank" rel="noopener noreferrer">
                        {route.name} <ArrowUpRight size={12} strokeWidth={STROKE} aria-hidden="true" />
                      </a>
                    ) : (
                      route.name
                    )}
                  </td>
                  <td className="mono">{route.port}</td>
                  <td>{route.visibility === "public" ? "Anyone" : "People with the link"}</td>
                  <td>{route.expires_at_unix ? fromNow(route.expires_at_unix) : "When unpublished"}</td>
                  <td>
                    {canRevoke && (
                      <button
                        type="button"
                        className="secondary"
                        disabled={revoke.isPending}
                        onClick={() => revoke.mutate(route.id)}
                        aria-label={`Unpublish ${route.name}`}
                      >
                        Unpublish
                      </button>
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
