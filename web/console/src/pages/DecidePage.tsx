import { useMutation, useQuery } from "@tanstack/react-query";
import { Link, useParams } from "react-router";
import { api, p } from "../api";
import { ErrorNote } from "../components/ErrorNote";

interface DecisionLink {
  thread: string;
  thread_title: string | null;
  machine: string;
  team: string;
  requested_by: string | null;
  tool: string;
  arguments: unknown;
  arguments_sha256: string;
}

/** Where `hearth thread approve` sends a person: one decision, shown in full.
 * Opening this page changes nothing; only the button approves. */
export function DecidePage() {
  const { token = "" } = useParams();
  const link = useQuery({
    queryKey: ["decision-link", token],
    queryFn: () => api.get<DecisionLink>(`/api/v1/decision-links/${p(token)}`),
    retry: false,
  });
  const approve = useMutation({
    mutationFn: () => api.act<{ thread: string }>(`/api/v1/decision-links/${p(token)}/approve`),
  });
  const decision = link.data;
  return (
    <section className="card" aria-labelledby="decide-heading">
      <h1 id="decide-heading">Approve this tool call?</h1>
      {link.error && <ErrorNote error={link.error} what="this decision" />}
      {link.isPending && <p role="status">Loading the decision…</p>}
      {decision && (
        <>
          <dl>
            <dt>Tool</dt>
            <dd><code>{decision.tool}</code></dd>
            <dt>Thread</dt>
            <dd><Link to={`/threads/${p(decision.thread)}`}>{decision.thread_title ?? decision.thread}</Link></dd>
            <dt>Machine</dt>
            <dd>{decision.team}/{decision.machine}</dd>
            <dt>Requested from a CLI token by</dt>
            <dd>{decision.requested_by ?? "a person with no verified email"}</dd>
            <dt>Arguments digest</dt>
            <dd><code>{decision.arguments_sha256}</code></dd>
          </dl>
          <pre>{JSON.stringify(decision.arguments, null, 2)}</pre>
          {approve.error && <ErrorNote error={approve.error} what="approving" />}
          {approve.isSuccess ? (
            <p role="status">
              Approved. <Link to={`/threads/${p(decision.thread)}`}>Go to the thread</Link>
            </p>
          ) : (
            <p className="small">
              <button type="button" disabled={approve.isPending} onClick={() => approve.mutate()}>
                Approve
              </button>{" "}
              To deny it instead, <Link to={`/threads/${p(decision.thread)}`}>open the thread</Link>.
            </p>
          )}
        </>
      )}
    </section>
  );
}
