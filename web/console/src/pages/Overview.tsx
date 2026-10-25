import { ArrowUp, ArrowUpRight, Box, Building2, ChevronDown, House, ListChecks, Server, SlidersHorizontal, Users } from "lucide-react";
import { type FormEvent, type KeyboardEvent, useEffect, useId, useRef, useState } from "react";
import { Link, useNavigate } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { ConsolePage } from "../components/ConsolePage";
import { STROKE } from "../components/Glyphs";
import { ModeControl } from "../components/ModeControl";
import { useWorkspace } from "../components/Shell";
import { StateBadge } from "../components/StateBadge";
import { ProviderField } from "../components/ProviderField";
import { isWorkdir, sshHost, WORKDIR_HINT } from "../format";
import { useMachines, useMe, useModels, useRecentAudit, useStartThread } from "../queries";
import { can, isTeamAdmin } from "../roles";
import type { Me, ThreadMode } from "../types";
import { AuditTable } from "./AuditTable";

/** Home: a composer to start a thread on one of the team's machines
 * (docs/plans/console-c2-chat.md C2-D5), then every team's machines at a
 * glance, and what happened lately for teams the person administers. */
export function Overview() {
  const me = useMe();
  const teams = me.data?.teams ?? [];
  if (teams.length === 0) {
    return (
      <ConsolePage title="Overview" description="A home for your agents and the work ahead." icon={House}>
        <section className="workspace-welcome"><span className="console-eyebrow"><Building2 size={14} aria-hidden="true" />Your workspace starts here</span><h2>Build a place for your agents to work.</h2><p>Machines, conversations and shared knowledge live in a team. {me.data?.user.instance_admin ? "Create your first team to bring them together." : "Ask a team owner to add you by your account email."}</p><Link className="button" to="/teams">Set up workspace<ArrowUpRight size={14} aria-hidden="true" /></Link></section>
        <div className="workspace-feature-grid">{[
          { name: "Machines", to: "/machines", icon: Server, text: "Persistent environments for your code and agents." },
          { name: "Tasks", to: "/tasks", icon: ListChecks, text: "Follow work from the first idea to the final check." },
          { name: "Teammates", to: "/teammates", icon: Users, text: "Give agents repeatable roles and responsibilities." },
        ].map(item => <Link key={item.to} to={item.to}><item.icon size={20} strokeWidth={1.5} aria-hidden="true" /><h3>{item.name}<ArrowUpRight size={13} aria-hidden="true" /></h3><p>{item.text}</p></Link>)}</div>
      </ConsolePage>
    );
  }
  return (
    <ConsolePage title="Overview" description="Your machines, agents and recent work, together." icon={House}>
      <StartThread fallback={teams[0].slug} headingLevel={2} />
      {teams.map((t) => (
        <TeamSummary key={t.slug} team={t} />
      ))}
    </ConsolePage>
  );
}

function TeamSummary({ team }: { team: Me["teams"][number] }) {
  const machines = useMachines(team.slug);
  const admin = isTeamAdmin(team.role);
  const audit = useRecentAudit(team.slug, admin);
  const slug = encodeURIComponent(team.slug);
  const running = machines.data?.filter((m) => m.state === "running").length ?? 0;
  return (
    <section className="card" aria-labelledby={`team-${team.slug}`}>
      <div className="card-head">
        <h2 id={`team-${team.slug}`}>
          {team.name} <span className="dim small">· you are {team.role === "member" ? "a" : "an"} {team.role}</span>
        </h2>
        {machines.data && (
          <span className="dim small">
            {running} of {machines.data.length} running
          </span>
        )}
      </div>
      {machines.error && <ErrorNote error={machines.error} what={`team ${team.slug}`} />}
      {machines.data?.length === 0 && <p className="dim">No machines you can see yet.</p>}
      {machines.data && machines.data.length > 0 && (
        <ul className="machine-list">
          {machines.data.map((m) => (
            <li key={m.id}>
              <Link to={`/machines/${slug}/${encodeURIComponent(m.name)}`} className="mono">
                {m.name}
              </Link>
              <StateBadge machine={m} />
              <span className="dim mono small">{sshHost(team.slug, m.name)}</span>
            </li>
          ))}
        </ul>
      )}
      <p className="links">
        <Link to={`/machines/${slug}`}>Machines</Link> · <Link to={`/teams/${slug}`}>Members</Link>
        {admin && (
          <>
            {" "}
            · <Link to={`/audit/${slug}`}>Audit log</Link>
          </>
        )}
      </p>
      {admin && (
        <>
          <h3>Recent activity</h3>
          {audit.error && <ErrorNote error={audit.error} what="the audit log" />}
          {audit.data?.rows.length === 0 && <p className="dim">Nothing recorded yet.</p>}
          {audit.data && audit.data.rows.length > 0 && <AuditTable rows={audit.data.rows} showMachine />}
        </>
      )}
    </section>
  );
}

/** "What should your agents work on?": the task, the machine it runs on
 * (one the person can steer), its mode and model, and where it starts. */
export function StartThread({ fallback, threadBase = "/threads", headingLevel = 1 }: { fallback: string; threadBase?: "/threads" | "/chat"; headingLevel?: 1 | 2 }) {
  const { team = fallback } = useWorkspace();
  const machines = useMachines(team);
  const models = useModels();
  const start = useStartThread(team);
  const pending = useRef(false);
  const navigate = useNavigate();
  const ids = { task: useId(), dir: useId(), check: useId() };
  const [message, setMessage] = useState("");
  const [machine, setMachine] = useState("");
  const [mode, setMode] = useState<ThreadMode>("ask");
  const [model, setModel] = useState("");
  const [provider, setProvider] = useState("builtin");
  const [workdir, setWorkdir] = useState("~");
  const [verify, setVerify] = useState("");
  const [tried, setTried] = useState(false);
  const steerable = (machines.data ?? []).filter((m) => can(m.my_role, "steer"));
  const on = steerable.find((m) => m.name === machine)?.name ?? steerable[0]?.name ?? "";
  const badDir = !isWorkdir(workdir);
  const Heading = headingLevel === 1 ? "h1" : "h2";
  useEffect(() => { setProvider("builtin"); }, [team, on]);

  function submit(e?: FormEvent) {
    e?.preventDefault();
    setTried(true);
    if (!message.trim() || !on || badDir || pending.current) return;
    pending.current = true;
    start.mutate(
      {
        machine: on,
        message,
        mode,
        workdir,
        ...(model ? { model } : {}),
        ...(provider !== "builtin" ? { provider } : {}),
        ...(verify.trim() ? { verify: verify.trim() } : {}),
      },
      {
        onSuccess: (t) => navigate(`${threadBase}/${encodeURIComponent(t.id)}`),
        onSettled: () => { pending.current = false; },
      },
    );
  }
  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      submit();
    }
  }

  return (
    <section className="home" aria-labelledby="home-title">
      <Heading id="home-title">What should your agents work on?</Heading>
      {machines.error && <ErrorNote error={machines.error} what={`team ${team}`} />}
      {machines.data && steerable.length === 0 ? (
        <p className="dim">
          There is no machine in this team you can steer yet.{" "}
          <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link>
        </p>
      ) : (
        <form className="composer home-composer" aria-busy={start.isPending} onSubmit={submit} noValidate>
          <label htmlFor={ids.task} className="visually-hidden">
            Task
          </label>
          <textarea
            id={ids.task}
            rows={3}
            value={message}
            disabled={start.isPending}
            placeholder="Describe a task, ask a question, or share an idea…"
            aria-invalid={tried && !message.trim() ? true : undefined}
            onChange={(e) => setMessage(e.target.value)}
            onKeyDown={onKey}
          />
          <ProviderField team={team} machine={on} value={provider} onChange={setProvider} />
          <div className="composer-foot">
            <label className="control">
              <Server size={15} strokeWidth={STROKE} aria-hidden="true" />
              <span className="visually-hidden">Machine</span>
              <select value={on} onChange={(e) => { setMachine(e.target.value); setProvider("builtin"); }}>
                {steerable.map((m) => (
                  <option key={m.id} value={m.name}>
                    {m.name}
                  </option>
                ))}
              </select>
              <ChevronDown size={14} strokeWidth={STROKE} aria-hidden="true" />
            </label>
            <ModeControl mode={mode} onChange={setMode} />
            {models.data && models.data.models.length > 1 && (
              <label className="control">
                <Box size={15} strokeWidth={STROKE} aria-hidden="true" />
                <span className="visually-hidden">Model</span>
                <select value={model} onChange={(e) => setModel(e.target.value)}>
                  <option value="">{models.data.default}</option>
                  {models.data.models
                    .filter((m) => m !== models.data.default)
                    .map((m) => (
                      <option key={m} value={m}>
                        {m}
                      </option>
                    ))}
                </select>
                <ChevronDown size={14} strokeWidth={STROKE} aria-hidden="true" />
              </label>
            )}
            <span className="composer-status" />
            <button
              type="submit"
              className="round send"
              aria-label="Start"
              title="Start"
              disabled={start.isPending || !on}
            >
              <ArrowUp size={16} strokeWidth={2} aria-hidden="true" />
            </button>
          </div>
          <details className="options" open={tried && badDir}>
            <summary>
              <SlidersHorizontal size={13} strokeWidth={STROKE} aria-hidden="true" />
              Where it starts, and how it checks its work
            </summary>
            <div className="row">
              <div className="field">
                <label htmlFor={ids.dir} className="label">
                  Working directory
                </label>
                <input
                  id={ids.dir}
                  className="mono"
                  value={workdir}
                  aria-invalid={tried && badDir ? true : undefined}
                  onChange={(e) => setWorkdir(e.target.value)}
                />
                {tried && badDir && <span className="field-error">{WORKDIR_HINT}</span>}
              </div>
              <div className="field">
                <label htmlFor={ids.check} className="label">
                  Check when done (optional)
                </label>
                <input
                  id={ids.check}
                  className="mono"
                  value={verify}
                  placeholder="cargo test"
                  onChange={(e) => setVerify(e.target.value)}
                />
              </div>
            </div>
          </details>
          {tried && !message.trim() && <p className="field-error small">Say what the agent should do.</p>}
          {start.error && <ErrorNote error={start.error} what="the new thread" />}
        </form>
      )}
    </section>
  );
}
