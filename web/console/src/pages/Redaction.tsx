import { useMemo, useState } from "react";
import { Link } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { NotReached, ProfileBadge, RunBadge, RunControls, RunProgress, redacted } from "../components/RedactionParts";
import { TableWrap } from "../components/TableWrap";
import { ago, timestamp } from "../format";
import { useRedaction, useRedactionActions } from "../queries";
import type { RedactionProfile, RedactionRule, RedactionRun } from "../types";

// Historical redaction (docs/plans/historical-redaction.md): instance admins
// only, the server's rule; the nav shows the page to them alone.

const OPEN = ["queued", "running", "paused", "cancelling"];

export function Redaction() {
  const overview = useRedaction();
  const data = overview.data;
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Redaction</h1>
          <p className="sub">Find secrets in stored history and replace them with markers, across every team.</p>
        </div>
      </div>
      {overview.error && <ErrorNote error={overview.error} what="redaction" />}
      {overview.isPending && <p role="status">Loading redaction…</p>}
      {data && (
        <>
          <section className="card" aria-labelledby="runs">
            <h2 id="runs">Runs</h2>
            {data.runs.length === 0 ? (
              <p className="empty">No runs yet. Publishing a profile starts one.</p>
            ) : (
              <ul className="redaction-runs" aria-label="Run list">
                {data.runs.map((run) => (
                  <RunItem key={run.id} run={run} />
                ))}
              </ul>
            )}
          </section>
          <Profiles profiles={data.profiles} runs={data.runs} />
          <NewProfile rules={data.rules} />
          <NotReached />
        </>
      )}
    </>
  );
}

function RunItem({ run }: { run: RedactionRun }) {
  return (
    <li className="redaction-run">
      <div className="redaction-run-head">
        <Link to={`/redaction/runs/${encodeURIComponent(run.id)}`}>{run.profile_name}</Link>
        <RunBadge state={run.state} />
      </div>
      <RunProgress run={run} />
      <p className="dim small">
        {redacted(run.counts).toLocaleString()} items redacted
        {run.deferred > 0 && ` · ${run.deferred} thread${run.deferred === 1 ? "" : "s"} left for later`} · asked{" "}
        <span title={timestamp(run.created_at_unix)}>{ago(run.created_at_unix)}</span>
      </p>
      {run.error && <p className="error">{run.error}</p>}
      <RunControls run={run} />
    </li>
  );
}

function Profiles({ profiles, runs }: { profiles: RedactionProfile[]; runs: RedactionRun[] }) {
  const { profile, start } = useRedactionActions();
  const [asking, setAsking] = useState<{ p: RedactionProfile; action: "publish" | "retire" } | null>(null);
  const open = new Set(runs.filter((r) => OPEN.includes(r.state)).map((r) => r.profile_id));
  return (
    <section className="card redaction-profiles" aria-labelledby="profiles">
      <h2 id="profiles">Profiles</h2>
      <p className="dim">
        A profile names the rules a run applies, one by one. It never changes once created; publishing it starts a run.
      </p>
      {profiles.length === 0 ? (
        <p className="empty">No profiles yet.</p>
      ) : (
        <TableWrap label="Profile list">
          <table>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Status</th>
                <th scope="col">Rules</th>
                <th scope="col">Created</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {profiles.map((p) => (
                <tr key={p.id}>
                  <td>{p.name}</td>
                  <td>
                    <ProfileBadge status={p.status} />
                  </td>
                  <td>{p.rules.length}</td>
                  <td className="nowrap">
                    <span title={timestamp(p.created_at_unix)}>{ago(p.created_at_unix)}</span>
                  </td>
                  <td className="actions">
                    {p.status === "draft" && (
                      <button type="button" className="small" onClick={() => setAsking({ p, action: "publish" })}>
                        Publish
                      </button>
                    )}
                    {p.status === "published" && !open.has(p.id) && (
                      <button
                        type="button"
                        className="secondary small"
                        disabled={start.isPending}
                        onClick={() => start.mutate(p.id)}
                      >
                        Run again
                      </button>
                    )}
                    {p.status === "published" && (
                      <button type="button" className="secondary small" onClick={() => setAsking({ p, action: "retire" })}>
                        Retire
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableWrap>
      )}
      {start.error && <ErrorNote error={start.error} what="the run" />}
      <Dialog
        open={asking !== null}
        onClose={() => setAsking(null)}
        title={asking?.action === "publish" ? "Publish and run?" : "Retire this profile?"}
      >
        {asking && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              profile.mutate({ id: asking.p.id, action: asking.action }, { onSuccess: () => setAsking(null) });
            }}
          >
            {asking.action === "publish" ? (
              <p>
                Publishing <strong>{asking.p.name}</strong> starts a run over everything stored, in every team. What its{" "}
                {asking.p.rules.length} rules find is replaced for good: Hearth keeps no copy of the original text.
              </p>
            ) : (
              <p>
                Retiring <strong>{asking.p.name}</strong> stops its run at the next write. What it already replaced stays
                replaced.
              </p>
            )}
            {profile.error && <ErrorNote error={profile.error} what="the profile" />}
            <footer className="dialog-foot">
              <button type="button" className="secondary" onClick={() => setAsking(null)}>
                Back
              </button>
              <button type="submit" className="danger" data-autofocus disabled={profile.isPending}>
                {asking.action === "publish" ? "Publish and run" : "Retire"}
              </button>
            </footer>
          </form>
        )}
      </Dialog>
    </section>
  );
}

function NewProfile({ rules }: { rules: RedactionRule[] }) {
  const { create } = useRedactionActions();
  const usable = useMemo(() => rules.filter((r) => r.unsupported === null), [rules]);
  const defaults = useMemo(() => usable.filter((r) => r.default).map((r) => r.id), [usable]);
  const [choosing, setChoosing] = useState(false);
  const [name, setName] = useState("");
  const [chosen, setChosen] = useState<Set<string>>(() => new Set(defaults));
  const [filter, setFilter] = useState("");
  const shown = usable.filter((r) => r.id.includes(filter.trim().toLowerCase()));
  const nameOk = name.trim().length >= 1 && name.trim().length <= 100;
  return (
    <section className="card" aria-labelledby="new-profile">
      <h2 id="new-profile">New profile</h2>
      <p className="dim">
        The default profile names {defaults.length} rules for token formats a scan can tell apart from prose. Of the{" "}
        {rules.length} rules, {rules.length - usable.length} match file paths only and can never be enabled.
      </p>
      {!choosing ? (
        <div className="button-row">
          <button type="button" disabled={create.isPending} onClick={() => create.mutate({})}>
            {create.isPending ? "Creating…" : "Create the default profile"}
          </button>
          <button type="button" className="secondary" onClick={() => setChoosing(true)}>
            Choose rules…
          </button>
        </div>
      ) : (
        <form
          noValidate
          onSubmit={(e) => {
            e.preventDefault();
            if (nameOk && chosen.size > 0)
              create.mutate(
                { name: name.trim(), rules: [...chosen].sort() },
                {
                  onSuccess: () => {
                    setChoosing(false);
                    setName("");
                  },
                },
              );
          }}
        >
          <div className="row">
            <Field label="Name" error={name !== "" && !nameOk ? "A name has 1 to 100 characters." : undefined}>
              <input value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
            </Field>
            <Field label="Filter rules" hint={`${chosen.size} chosen`}>
              <input value={filter} onChange={(e) => setFilter(e.target.value)} autoComplete="off" />
            </Field>
          </div>
          <fieldset className="rule-list">
            <legend className="visually-hidden">Rules</legend>
            {shown.map((r) => (
              <label key={r.id} className="check">
                <input
                  type="checkbox"
                  checked={chosen.has(r.id)}
                  onChange={(e) => {
                    const next = new Set(chosen);
                    if (e.target.checked) next.add(r.id);
                    else next.delete(r.id);
                    setChosen(next);
                  }}
                />
                <span className="mono">{r.id}</span>
              </label>
            ))}
          </fieldset>
          {create.error && <ErrorNote error={create.error} what="the profile" />}
          <div className="button-row">
            <button type="submit" disabled={!nameOk || chosen.size === 0 || create.isPending}>
              {create.isPending ? "Creating…" : "Create draft"}
            </button>
            <button type="button" className="secondary" onClick={() => setChoosing(false)}>
              Back
            </button>
          </div>
        </form>
      )}
      {!choosing && create.error && <ErrorNote error={create.error} what="the profile" />}
    </section>
  );
}
