import { useMemo, useState } from "react";
import { ArrowDown, CircleDashed, FileKey2, ScanLine } from "lucide-react";
import { Link } from "react-router";
import { ConsolePage } from "../components/ConsolePage";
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
  const active = data?.runs.filter(run => OPEN.includes(run.state)) ?? [];
  const failed = data?.runs.filter(run => run.state === "failed") ?? [];
  return (
    <ConsolePage title="Redaction" area="Security" icon={ScanLine} description="Find and replace secrets in stored history, across every team.">
      {overview.error && <ErrorNote error={overview.error} what="redaction" />}
      {overview.isPending && <div className="console-skeleton" role="status" aria-label="Loading redaction"><span>Loading redaction…</span><i /><i /></div>}
      {data && (
        <>
          <section className="redaction-overview" aria-label="Redaction status">
            <div><span className="console-eyebrow"><CircleDashed size={14} aria-hidden="true" />Stored history</span><h2>{active.length ? `${active.length} ${active.length === 1 ? "run" : "runs"} in progress` : failed.length ? "Review failed runs" : data.runs.length ? "No active run" : "Ready for your first scan"}</h2><p>{data.runs.length ? "Review run results and manage the rules that find secrets." : "Create a rule profile, then publish it to scan your stored conversations."}</p><span className="console-status-label">Instance-wide · Admin access</span></div>
            <div className="redaction-signal" aria-hidden="true"><span><FileKey2 size={14} />Stored text</span><div><i /><i /><i /><i /><i /></div><ArrowDown size={16} /><code>[REDACTED]</code></div>
          </section>
          <div className="redaction-setup-grid"><NewProfile rules={data.rules} /><aside className="redaction-guide" aria-label="Redaction workflow"><h2>From rules to results</h2><ol><li><span>01</span><div><strong>Create a profile</strong><p>Choose the token formats to detect.</p></div></li><li><span>02</span><div><strong>Publish and scan</strong><p>Review the warning before permanently replacing matches.</p></div></li><li><span>03</span><div><strong>Review the run</strong><p>Follow progress, replacements and deferred work.</p></div></li></ol></aside></div>
          <section className="console-panel redaction-history" aria-labelledby="runs">
            <header className="console-section-head"><h2 id="runs">Runs</h2><span>{data.runs.length} total</span></header>
            {data.runs.length === 0 ? (
              <div className="console-empty-row"><ScanLine size={20} aria-hidden="true" /><div><strong>No runs yet</strong><p>Publishing a profile starts one. Your run history will appear here.</p></div></div>
            ) : (
              <ul className="redaction-runs" aria-label="Run list">
                {data.runs.map((run) => (
                  <RunItem key={run.id} run={run} />
                ))}
              </ul>
            )}
          </section>
          <Profiles profiles={data.profiles} runs={data.runs} />
          <details className="console-inline-details redaction-limitations"><summary>Scope and limitations</summary><NotReached /></details>
        </>
      )}
    </ConsolePage>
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
    <section className="console-panel redaction-profiles" aria-labelledby="profiles">
      <header className="console-section-head"><h2 id="profiles">Profiles</h2><span>{profiles.length} rule sets</span></header>
      {profiles.length === 0 ? (
        <div className="console-empty-row"><FileKey2 size={20} aria-hidden="true" /><div><strong>No profiles yet</strong><p>Create a draft above. Publishing it starts a scan.</p></div></div>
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
      <p className="console-section-note">Profiles are fixed rule sets. Publishing a profile starts a run; existing profiles cannot be edited.</p>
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
    <section className="console-panel redaction-setup" aria-labelledby="new-profile">
      <span className="console-eyebrow"><FileKey2 size={14} aria-hidden="true" />Rule configuration</span>
      <h2 id="new-profile">New profile</h2>
      <div className="redaction-rule-count"><strong>{defaults.length}</strong><span>default detection rules</span></div>
      <p className="dim">
        Start with token formats the scan can distinguish from prose, or choose your own rules.
      </p>
      <p className="console-section-note">{rules.length} rules in the catalog · {rules.length - usable.length} file-path-only rules cannot be enabled.</p>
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
