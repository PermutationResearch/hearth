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
      <div className="card-head">
        <h2 id="skills-list">Skills</h2>
        <span className="usage-inline" title="What the skill index new threads are given uses">
          <meter min={0} max={listing.index_cap} value={listing.index_used} aria-label="Index characters used" />
          Index {listing.index_used.toLocaleString()} / {listing.index_cap.toLocaleString()} characters
        </span>
      </div>
      {listing.index_omitted > 0 && (
        <p className="small state-warn">
          {listing.index_omitted} published skill{listing.index_omitted === 1 ? " does" : "s do"} not fit the index:
          retire one to make room.
        </p>
      )}
      {names.length === 0 ? (
        <p className="dim">No skills yet. Start with a task your team repeats, such as reviewing an update or preparing a release.</p>
      ) : (
        <ul className="rows">
          {names.map((name) => (
            <SkillRow
              key={name}
              versions={listing.skills.filter((s) => s.name === name).sort((a, b) => b.version - a.version)}
              canManage={listing.can_manage}
              move={move}
            />
          ))}
        </ul>
      )}
      {move.error && <ErrorNote error={move.error} what={`team ${team}'s skills`} />}
    </section>
  );
}

type Move = ReturnType<typeof useSkillActions>["move"];

/** One skill: its newest version as the row, earlier versions under it. */
function SkillRow({ versions, canManage, move }: { versions: SkillVersion[]; canManage: boolean; move: Move }) {
  const [latest, ...older] = versions;
  const [open, setOpen] = useState(false);
  return (
    <li>
      <div className="row-main">
        <div className="row-title">
          <span className="row-name mono">{latest.name}</span>
          <span className="chip">v{latest.version}</span>
          <SkillState s={latest} />
        </div>
        <p className="row-text">{latest.description}</p>
        {older.length > 0 && (
          <ul className="sub-rows" aria-label={`Earlier versions of ${latest.name}`}>
            {older.map((s) => (
              <OlderVersion key={s.id} s={s} canManage={canManage} move={move} />
            ))}
          </ul>
        )}
      </div>
      <div className="row-side">
        <span title={timestamp(latest.created_at_unix)}>{written(latest)}</span>
        <Actions s={latest} canManage={canManage} move={move} open={open} onToggle={() => setOpen(!open)} />
      </div>
      {open && <pre className="skill-body row-full">{latest.body}</pre>}
    </li>
  );
}

function OlderVersion({ s, canManage, move }: { s: SkillVersion; canManage: boolean; move: Move }) {
  const [open, setOpen] = useState(false);
  return (
    <li>
      <span>v{s.version}</span>
      <SkillState s={s} />
      <span title={timestamp(s.created_at_unix)}>{written(s)}</span>
      <Actions s={s} canManage={canManage} move={move} open={open} onToggle={() => setOpen(!open)} />
      {open && <pre className="skill-body row-full">{s.body}</pre>}
    </li>
  );
}

function written(s: SkillVersion): string {
  return `${ago(s.created_at_unix)}${s.created_by ? ` by ${s.created_by}` : ""}`;
}

function SkillState({ s }: { s: SkillVersion }) {
  if (s.state === "published") {
    return <span className="chip dot tone-ok" title={`Published on eval run ${s.eval_run ?? ""}`}>Published</span>;
  }
  return <span className="chip dot">{s.state === "draft" ? "Draft" : "Retired"}</span>;
}

/** The procedure, then what a manager may do: publish a draft, retire a
 * version still offered or waiting. */
function Actions({ s, canManage, move, open, onToggle }: { s: SkillVersion; canManage: boolean; move: Move; open: boolean; onToggle: () => void }) {
  const label = `${s.name} version ${s.version}`;
  return (
    <span className="row-actions">
      <button type="button" className="quiet small" aria-expanded={open} onClick={onToggle}>
        Procedure
      </button>
      {canManage && s.state !== "retired" && (
        <button
          type="button"
          className="quiet small"
          aria-label={`Retire ${label}`}
          disabled={move.isPending}
          onClick={() => move.mutate({ id: s.id, verb: "retire" })}
        >
          Retire
        </button>
      )}
      {canManage && s.state === "draft" && (
        <button
          type="button"
          className="small"
          aria-label={`Publish ${label}`}
          disabled={move.isPending}
          onClick={() => move.mutate({ id: s.id, verb: "publish" })}
        >
          Publish
        </button>
      )}
    </span>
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
