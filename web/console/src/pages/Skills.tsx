import { Puzzle } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { useLayoutEffect, useRef, useState } from "react";
import { useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { KnowledgeAssistant } from "../components/KnowledgeAssistant";
import { Field } from "../components/Field";
import { ago, timestamp } from "../format";
import { useMe, useSkillActions, useTeamSkills } from "../queries";
import type { SkillsListing, SkillVersion } from "../types";

/** The server's limits (migration 46). */
export const NAME_MAX = 64;
export const DESCRIPTION_MAX = 200;
export const BODY_MAX = 20_000;

/** What is wrong with a draft as typed, if anything. */
export function draftProblem(name: string, description: string, body: string): string | null {
  const n = name.trim();
  if (n.length > NAME_MAX || !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(n))
    return `A name is lower case letters and digits joined by single hyphens, at most ${NAME_MAX} characters.`;
  const d = description.trim();
  if ([...d].length > DESCRIPTION_MAX) return `A description has at most ${DESCRIPTION_MAX} characters.`;
  if (/[\n\r\t]/.test(d)) return "Keep the description to one line.";
  if (d === "") return "Say when to use it, in one line.";
  if (body.trim() === "") return "Write the procedure.";
  if ([...body].length > BODY_MAX) return `A body has at most ${BODY_MAX.toLocaleString()} characters.`;
  return null;
}

/** A team's skills: procedures for a kind of task. Members write drafts; a
 * team's admins publish one only on a passing `improve` eval run for that
 * very version, and every new thread is offered the published index. */
export function TeamSkills() {
  const { team = "" } = useParams();
  const me = useMe();
  const skills = useTeamSkills(team);
  const membership = me.data?.teams.find((t) => t.slug === team);
  return (
    <ConsolePage title="Skills" description="Reusable procedures your agents can learn and apply." icon={Puzzle} area={membership?.name ?? team}>
      <p className="dim">Teach the team a repeatable way to work: write a procedure, test it on example tasks, then publish it for new conversations.</p>
      <details className="knowledge-details"><summary>How skills become available</summary>
        <p className="small dim">A saved draft is inactive. A team admin can publish it only after a passing <code>improve</code> evaluation for that exact version. Published skills are offered to new conversations; the agent loads their procedure when relevant.</p>
        <p className="small dim">Advanced: create evaluation cases and run the evaluation through Hearth’s CLI before publishing. Team admins publish and retire versions.</p>
      </details>
      {skills.error != null && <ErrorNote error={skills.error} what={`team ${team}'s skills`} />}
      {skills.isPending && !skills.error && <p role="status">Loading skills…</p>}
      {skills.data && <SkillList team={team} listing={skills.data} />}
      {skills.data && <AddDraft team={team} />}
    </ConsolePage>
  );
}

function SkillList({ team, listing }: { team: string; listing: SkillsListing }) {
  const { move } = useSkillActions(team);
  const names = [...new Set(listing.skills.map((s) => s.name))];
  return (
    <section className="card" aria-labelledby="skills-list">
      <h2 id="skills-list">Skills</h2>
      <details className="knowledge-details"><summary>Index capacity</summary>
      <div className="notes-used">
        <meter min={0} max={listing.index_cap} value={listing.index_used} aria-label="Index characters used" />
        <span className="dim small">
          The index new threads are given uses {listing.index_used.toLocaleString()} of{" "}
          {listing.index_cap.toLocaleString()} characters.
        </span>
      </div>
      </details>
      {listing.index_omitted > 0 && (
        <p className="small state-warn">
          {listing.index_omitted} published skill{listing.index_omitted === 1 ? " does" : "s do"} not fit the index:
          retire one to make room.
        </p>
      )}
      {names.length === 0 ? (
        <p className="dim">No skills yet. Start with a task your team repeats, such as reviewing an update or preparing a release.</p>
      ) : (
        <ul className="notes">
          {names.map((name) => (
            <li key={name}>
              <h3 className="small">{name}</h3>
              <ul className="notes">
                {listing.skills
                  .filter((s) => s.name === name)
                  .map((s) => (
                    <Version key={s.id} s={s} canManage={listing.can_manage} move={move} />
                  ))}
              </ul>
            </li>
          ))}
        </ul>
      )}
      {move.error && <ErrorNote error={move.error} what={`team ${team}'s skills`} />}
    </section>
  );
}

function Version({
  s,
  canManage,
  move,
}: {
  s: SkillVersion;
  canManage: boolean;
  move: ReturnType<typeof useSkillActions>["move"];
}) {
  const [open, setOpen] = useState(false);
  const label = `${s.name} version ${s.version}`;
  return (
    <li>
      <p className="note-text">
        <strong>v{s.version}</strong> {s.description}
      </p>
      <div className="note-meta">
        <span className="dim small" title={timestamp(s.created_at_unix)}>
          Written {ago(s.created_at_unix)}
          {s.created_by ? ` by ${s.created_by}` : ""}
        </span>
        {s.state === "published" && (
          <span className="badge badge-ok small" title={`Published on eval run ${s.eval_run ?? ""}`}>
            Published
          </span>
        )}
        {s.state === "draft" && <span className="badge badge-idle small">Draft</span>}
        {s.state === "retired" && <span className="badge small">Retired</span>}
        <button type="button" className="secondary" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Hide procedure" : "Show procedure"}
        </button>
        {canManage && s.state === "draft" && (
          <button
            type="button"
            aria-label={`Publish ${label}`}
            disabled={move.isPending}
            onClick={() => move.mutate({ id: s.id, verb: "publish" })}
          >
            Publish
          </button>
        )}
        {canManage && s.state !== "retired" && (
          <button
            type="button"
            className="secondary"
            aria-label={`Retire ${label}`}
            disabled={move.isPending}
            onClick={() => move.mutate({ id: s.id, verb: "retire" })}
          >
            Retire
          </button>
        )}
      </div>
      {open && <pre className="skill-body">{s.body}</pre>}
    </li>
  );
}

function AddDraft({ team }: { team: string }) {
  const { draft } = useSkillActions(team);
  const [manual, setManual] = useState(false);
  const first = useRef<HTMLInputElement>(null);
  const reviewFocus = useRef(false);
  useLayoutEffect(() => {
    if (reviewFocus.current) { first.current?.focus(); reviewFocus.current = false; }
  });
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [body, setBody] = useState("");
  const touched = name !== "" || description !== "" || body !== "";
  const problem = touched ? draftProblem(name, description, body) : null;
  return (
    <section className="card" aria-labelledby="add-skill">
      <h2 id="add-skill">Create a skill</h2>
      <p className="small dim">For team {team} · Drafts stay inactive until tested and published.</p>
      <KnowledgeAssistant kind="skill" team={team} onDraft={value => {
        if (value.kind !== "skill") return;
        setName(value.name); setDescription(value.description); setBody(value.body); setManual(true);
        reviewFocus.current = true;
      }} />
      <details className="knowledge-details" open={manual} onToggle={e => setManual(e.currentTarget.open)}><summary>Write or edit manually</summary>
      <p className="dim small">
        A draft with the name of an existing skill becomes its next version. Nothing reaches a thread until a version is
        published.
      </p>
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (touched && !problem)
            draft.mutate(
              { name: name.trim(), description: description.trim(), body },
              {
                onSuccess: () => {
                  setName("");
                  setDescription("");
                  setBody("");
                },
              },
            );
        }}
      >
        <Field label="Name" hint="Lower case letters and digits joined by hyphens, such as db-migrations.">
          <input ref={first} value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label="When to use it" hint={`One line, at most ${DESCRIPTION_MAX} characters: the index shows it.`}>
          <input value={description} onChange={(e) => setDescription(e.target.value)} />
        </Field>
        <Field label="Procedure" error={problem ?? undefined}>
          <textarea rows={8} value={body} onChange={(e) => setBody(e.target.value)} />
        </Field>
        {draft.error && <ErrorNote error={draft.error} what="the draft" />}
        <button type="submit" disabled={!touched || problem !== null || draft.isPending}>
          {draft.isPending ? "Saving…" : "Save draft"}
        </button>
      </form>
      </details>
    </section>
  );
}
