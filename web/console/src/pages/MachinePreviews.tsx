import { ArrowUpRight, Globe } from "lucide-react";
import { Link } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { STROKE } from "../components/Glyphs";
import { fromNow } from "../format";
import { usePreviews, useRevokePreview } from "../queries";
import type { Machine } from "../types";

/** The machine's open previews: servers on its ports that a thread opened to
 * the people who may view it (`expose_port`). Shown only while there are some.
 * Revoking ends one at once; the server decides who may. */
export function MachinePreviews({ team, m, canRevoke }: { team: string; m: Machine; canRevoke: boolean }) {
  const previews = usePreviews(team, m.name);
  const revoke = useRevokePreview(team, m.name);
  if (!previews.error && !previews.data?.length) return null;
  return (
    <section aria-labelledby="previews" className="card">
      <h2 id="previews">
        <Globe size={18} strokeWidth={STROKE} aria-hidden="true" /> Previews
      </h2>
      <p className="dim">
        Servers on {m.name}'s ports that a thread opened. Only signed-in people who may view {m.name} can open them.
      </p>
      {previews.error && <ErrorNote error={previews.error} what={`${m.name}'s previews`} />}
      {revoke.error && <ErrorNote error={revoke.error} what="revoking the preview" />}
      {previews.data && previews.data.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Port</th>
                <th scope="col">Link</th>
                <th scope="col">Closes</th>
                <th scope="col">
                  <span className="visually-hidden">Revoke</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {previews.data.map((preview) => (
                <tr key={preview.id}>
                  <td className="mono">{preview.port}</td>
                  <td>
                    {preview.url ? (
                      <a href={preview.url} target="_blank" rel="noopener noreferrer" title={preview.url} className="preview-open">
                        Open preview <ArrowUpRight size={12} strokeWidth={STROKE} aria-hidden="true" />
                      </a>
                    ) : (
                      <span className="dim">not served now</span>
                    )}{" "}
                    <Link className="dim small" to={`/threads/${encodeURIComponent(preview.thread_id)}`}>
                      its thread
                    </Link>
                  </td>
                  <td>{fromNow(preview.expires_at_unix)}</td>
                  <td>
                    {canRevoke && (
                      <button
                        type="button"
                        className="secondary"
                        disabled={revoke.isPending}
                        onClick={() => revoke.mutate(preview.id)}
                        aria-label={`Revoke the preview of port ${preview.port}`}
                      >
                        Revoke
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
