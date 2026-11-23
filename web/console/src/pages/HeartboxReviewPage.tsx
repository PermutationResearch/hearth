import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useParams } from "react-router";
import { api, p } from "../api";
import { ErrorNote } from "../components/ErrorNote";

interface ReviewFile {
  path: string;
  status: "added" | "deleted" | "modified" | "unchanged";
  kind: "text" | "binary";
  before: { sha256: string; bytes: number } | null;
  after: { sha256: string; bytes: number } | null;
  diff?: string;
  truncated?: boolean;
}

/** A stored Heartbox review, as the server keeps it (heartbox_reviews.metadata). */
export interface HeartboxReview {
  id: string;
  session_id: string;
  generation: number;
  base: string;
  head: string;
  manifest_sha256: string;
  bundle_sha256: string;
  sha256: string;
  total_bytes: number;
  files: ReviewFile[];
}

/** The Heartbox a review came from: whose it is and what it started from. */
export interface HeartboxSource {
  id: string;
  team: string;
  login: string;
  seed_head: string;
  image: string;
  state: string;
}

const short = (hash: string) => hash.slice(0, 12);

/** What an import will publish, shown in full, and the one control that imports it.
 * `onImport` gets the manifest hash shown here; the server refuses any other. */
export function HeartboxReviewView({
  review,
  source,
  onImport,
  importing,
}: {
  review: HeartboxReview;
  source?: HeartboxSource;
  onImport: (request: { project: string; manifest_sha256: string }) => void;
  importing: boolean;
}) {
  const [project, setProject] = useState("");
  const changed = review.files.filter((f) => f.status !== "unchanged");
  return (
    <>
      <dl>
        <dt>Heartbox</dt>
        <dd><code>{review.session_id}</code></dd>
        {source && (
          <>
            <dt>Source</dt>
            <dd>
              {source.team}/{source.login}, started from <code>{short(source.seed_head)}</code> on {source.image}
            </dd>
          </>
        )}
        <dt>Review</dt>
        <dd><code>{review.id}</code> (generation {review.generation})</dd>
        <dt>Changes</dt>
        <dd><code>{short(review.base)}</code> to <code>{short(review.head)}</code>, {changed.length} {changed.length === 1 ? "file" : "files"}</dd>
        <dt>Bundle hash</dt>
        <dd><code>{review.bundle_sha256}</code></dd>
        <dt>Manifest hash</dt>
        <dd><code>{review.manifest_sha256}</code> <span className="dim">covers the bundle, base, head and every file below</span></dd>
      </dl>
      <section aria-label="What will change">
        {review.files.map((file) => (
          <details key={file.path} open={review.files.length <= 5}>
            <summary>
              <span className="chip">{file.status}</span> <code>{file.path}</code>
              {file.kind === "binary" && <span className="dim"> binary, {file.after?.bytes ?? 0} bytes</span>}
            </summary>
            {file.diff ? <pre className="diff">{file.diff}</pre> : <p className="dim">No text diff.</p>}
            {file.truncated && <p className="dim">The diff is cut short here; the whole file is in the review.</p>}
          </details>
        ))}
      </section>
      <form
        className="small"
        onSubmit={(event) => {
          event.preventDefault();
          onImport({ project: project.trim(), manifest_sha256: review.manifest_sha256 });
        }}
      >
        <label>
          Publish into project{" "}
          <input name="project" value={project} onChange={(event) => setProject(event.target.value)} required />
        </label>{" "}
        <button type="submit" disabled={importing || project.trim() === ""}>
          Approve and import
        </button>
        <p className="dim">
          Importing publishes these changes into the project's repository. Only a signed-in browser can do it, and only
          for the manifest hash above: if the review is not that one any more, the import is refused.
        </p>
      </form>
    </>
  );
}

/** Where `hearth heartbox import` sends a person: a review shown from the server's
 * records, imported only from here. Opening this page changes nothing. */
export function HeartboxReviewPage() {
  const { session = "", review = "" } = useParams();
  const base = `/api/v1/heartboxes/${p(session)}`;
  const loaded = useQuery({
    queryKey: ["heartbox-review", session, review],
    queryFn: () => api.get<HeartboxReview>(`${base}/reviews/${p(review)}`),
    retry: false,
  });
  const source = useQuery({
    queryKey: ["heartbox", session],
    queryFn: () => api.get<HeartboxSource>(base),
    retry: false,
  });
  const imported = useMutation({
    mutationFn: (request: { project: string; manifest_sha256: string }) =>
      api.post<{ id: string; state: string }>(`${base}/reviews/${p(review)}/import`, { id: crypto.randomUUID(), ...request }),
  });
  return (
    <section className="card" aria-labelledby="review-heading">
      <h1 id="review-heading">Import this Heartbox review?</h1>
      {loaded.error && <ErrorNote error={loaded.error} what="this review" />}
      {loaded.isPending && <p role="status">Loading the review…</p>}
      {loaded.data && (
        <>
          <HeartboxReviewView
            review={loaded.data}
            source={source.data}
            onImport={(request) => imported.mutate(request)}
            importing={imported.isPending || imported.isSuccess}
          />
          {imported.error && <ErrorNote error={imported.error} what="importing" />}
          {imported.data && (
            <p role="status">
              Import <code>{imported.data.id}</code> is {imported.data.state}.
            </p>
          )}
        </>
      )}
    </section>
  );
}
