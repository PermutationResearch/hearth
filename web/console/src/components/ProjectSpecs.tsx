import { useState } from "react";
import { useProjectSpecs } from "../workbench";
import { ErrorNote } from "./ErrorNote";
import "./Workbench.css";

/** A retained observation: opening the panel only reads the journal. */
export function ProjectSpecs({threadId, observedSeq, canRefresh}: {threadId: string; observedSeq: number; canRefresh: boolean}) {
  const [open, setOpen] = useState(false);
  const [chosen, setChosen] = useState("");
  const {query, refresh} = useProjectSpecs(threadId, observedSeq, open);
  const stored = query.data?.snapshot;
  const specs = stored?.snapshot;
  const node = specs?.nodes.find(item => item.path === chosen) ?? specs?.nodes[0];
  return <section className="project-specs" aria-label="Project specs">
    <div className="card-head">
      <button type="button" className="quiet small" aria-expanded={open} onClick={() => setOpen(!open)}>Project specs</button>
      {open && canRefresh && <button type="button" className="secondary small" disabled={refresh.isPending} onClick={() => refresh.mutate()}>
        {refresh.isPending ? "Reading specs…" : "Refresh specs"}
      </button>}
    </div>
    {open && <div className="workspace-observation">
      {query.error && <ErrorNote error={query.error} what="the project specs" />}
      {refresh.error && <ErrorNote error={refresh.error} what="refreshing specs" />}
      {query.isPending && <p className="dim small" role="status">Loading retained specs…</p>}
      {query.data && !stored && <p className="dim small">No spec snapshot recorded. An editor can refresh SPEC.md files and docs/specs from this workspace.</p>}
      {stored && specs && <>
        <p className="dim small">Snapshot #{stored.seq} · {new Date(stored.at * 1000).toLocaleString()} · {specs.files} documents. Refresh explicitly after files change.</p>
        {specs.truncated && <p role="alert" className="error small">This spec snapshot is incomplete.</p>}
        {specs.issues.length > 0 && <section aria-label="Spec validation issues"><h3 className="small">Validation issues</h3><ul>
          {specs.issues.map((issue, index) => <li key={`${issue.path}-${index}`} className="small"><span className="mono">{issue.path}</span>: {issue.message}</li>)}
        </ul></section>}
        {specs.nodes.length === 0 && <p className="dim small">No valid project contracts. Add a SPEC.md with TOML metadata, then refresh.</p>}
        {specs.nodes.length > 0 && <>
          <ul className="spec-list" aria-label="Project contracts">{specs.nodes.map(item => <li key={item.path}>
            <button type="button" className="quiet small" aria-current={item.path === node?.path ? "true" : undefined} onClick={() => setChosen(item.path)}>{item.title} <span className="dim">{item.id}</span></button>
          </li>)}</ul>
          {node && <article aria-label={`Contract ${node.title}`} className="spec-document">
            <h3>{node.title}</h3><p className="small dim"><span className="mono">{node.path}</span> · {node.type} · {node.status}</p>
            {node.parent && <p className="small">Parent: <span className="mono">{node.parent}</span></p>}
            {node.depends_on.length > 0 && <p className="small">Depends on: {node.depends_on.join(", ")}</p>}
            <details><summary className="small">Source hash</summary><code className="spec-hash">{node.sha256}</code></details>
            <pre className="spec-body">{node.body}</pre>
          </article>}
        </>}
      </>}
    </div>}
  </section>;
}
