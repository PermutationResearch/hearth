import { useLayoutEffect, useRef, useState } from "react";
import { useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Gavel } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { KnowledgeAssistant } from "../components/KnowledgeAssistant";
import { Field } from "../components/Field";
import { RuleMatch } from "../components/RuleLine";
import { TableWrap } from "../components/TableWrap";
import { ago, timestamp } from "../format";
import { useMe, useRuleActions, useTeamRules } from "../queries";
import { isTeamAdmin } from "../roles";
import { DECISIONS, DECISION_HELP, REASON_MAX, commandWords, reasonProblem } from "../rules";
import type { NewRule, RuleDecision, RulesListing } from "../types";

/** A team's approval rules (docs/plans/approval-rules.md): every tool call of
 * the team's threads is decided with them, on top of the thread's mode.
 * Members read them, so a person can see why a call waited; team admins and
 * owners add and remove them. */
export function TeamRules() {
  const { team = "" } = useParams();
  const me = useMe();
  const rules = useTeamRules(team);
  const membership = me.data?.teams.find((t) => t.slug === team);
  const canWrite = isTeamAdmin(membership?.role);
  return (
    <ConsolePage title="Approval rules" area={membership?.name ?? team} icon={Gavel} description="Decide when agents should ask, proceed, or stop.">
      <p className="dim">Set approval preferences for this team's tool calls. Rules take effect on the next matching call.{!canWrite && " Team admins manage these rules."}</p>
      <details className="knowledge-details"><summary>How rules are applied</summary>
        <p className="small dim">Deny blocks a matching call. Ask pauses it for the person who started the conversation. Allow skips that approval. Deny takes priority over ask, then allow; a tool that leaves the machine always waits.</p>
        <p className="small dim">Rules match command text and help prevent mistakes. They are not a security boundary: scripts and other interpreters can run commands indirectly. Every command is journaled.</p>
      </details>
      <section className="card" aria-labelledby="rules-list">
        <h2 id="rules-list">Rules</h2>
        {rules.error != null && <ErrorNote error={rules.error} what={`team ${team}'s rules`} />}
        {rules.isPending && !rules.error && <p role="status">Loading rules…</p>}
        {rules.data && <RuleTable team={team} listing={rules.data} canWrite={canWrite} />}
      </section>
      {canWrite && rules.data && <AddRule team={team} listing={rules.data} />}
    </ConsolePage>
  );
}

const DECISION_BADGE: Record<RuleDecision, string> = { deny: "badge-warn", ask: "badge-busy", allow: "badge-ok" };

function RuleTable({ team, listing, canWrite }: { team: string; listing: RulesListing; canWrite: boolean }) {
  const { remove } = useRuleActions(team);
  if (listing.rules.length === 0) return <p className="dim">No rules: each thread's mode decides its calls.</p>;
  return (
    <>
      <TableWrap label="Approval rules">
        <table>
          <thead>
            <tr>
              <th scope="col">Rule</th>
              <th scope="col">Matches</th>
              <th scope="col">Reason</th>
              <th scope="col">Added</th>
              {canWrite && (
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              )}
            </tr>
          </thead>
          <tbody>
            {listing.rules.map((r) => (
              <tr key={r.id}>
                <td className="nowrap">
                  #{r.id} <span className={`badge small ${DECISION_BADGE[r.decision]}`}>{r.decision}</span>
                </td>
                <td>
                  <RuleMatch rule={r} />
                </td>
                <td>{r.reason}</td>
                <td className="nowrap dim small" title={timestamp(r.created_at_unix)}>
                  {ago(r.created_at_unix)}
                  {r.created_by ? ` by ${r.created_by}` : ""}
                </td>
                {canWrite && (
                  <td className="actions">
                    <button
                      type="button"
                      className="secondary"
                      aria-label={`Remove rule #${r.id}: ${r.summary}`}
                      disabled={remove.isPending}
                      onClick={() => remove.mutate(r.id)}
                    >
                      Remove
                    </button>
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </table>
      </TableWrap>
      <p className="dim small">
        {listing.used} of {listing.cap} rules.
      </p>
      {remove.error && <ErrorNote error={remove.error} what={`team ${team}'s rules`} />}
    </>
  );
}

/** The rule the form describes, or what is wrong with it; null while a
 * required field is empty. */
export function newRule(
  decision: RuleDecision,
  tool: string,
  command: string,
  reason: string,
): { rule: NewRule } | { problem: string } | null {
  const t = tool.trim();
  if (t === "" || reason.trim() === "") return null;
  const why = reasonProblem(reason);
  if (why) return { problem: why };
  const rule: NewRule = { decision, tool: t, reason: reason.trim() };
  if (command.trim() !== "") {
    if (t !== "bash") return { problem: "Only bash rules name a command; other rules cover every call of their tool." };
    const words = commandWords(command);
    if ("problem" in words) return words;
    rule.command = words.words;
  }
  return { rule };
}

function AddRule({ team, listing }: { team: string; listing: RulesListing }) {
  const { add } = useRuleActions(team);
  const [manual, setManual] = useState(false);
  const first = useRef<HTMLSelectElement>(null);
  const reviewFocus = useRef(false);
  useLayoutEffect(() => {
    if (reviewFocus.current) { first.current?.focus(); reviewFocus.current = false; }
  });
  const [decision, setDecision] = useState<RuleDecision>("ask");
  const [tool, setTool] = useState("bash");
  const [command, setCommand] = useState("");
  const [reason, setReason] = useState("");
  // Only bash rules name a command; the field shows for bash alone.
  const bash = tool.trim() === "bash";
  const made = newRule(decision, tool, bash ? command : "", reason);
  const full = listing.used >= listing.cap;
  const words = bash && command.trim() !== "" ? commandWords(command) : null;
  return (
    <section className="card" aria-labelledby="add-rule">
      <h2 id="add-rule">Add a rule</h2>
      <p className="small dim">For team {team} · Saving changes approval behavior for matching calls.</p>
      <KnowledgeAssistant kind="rule" team={team} onDraft={value => {
        if (value.kind !== "rule") return;
        setDecision(value.decision); setTool(value.tool); setCommand(value.command); setReason(value.reason); setManual(true);
        reviewFocus.current = true;
      }} />
      <details className="knowledge-details" open={manual} onToggle={e => setManual(e.currentTarget.open)}><summary>Write or edit manually</summary>
      <form
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          if (made && "rule" in made && !full)
            add.mutate(made.rule, {
              onSuccess: () => {
                setCommand("");
                setReason("");
              },
            });
        }}
      >
        <div className="row">
          <Field label="Decision" hint={DECISION_HELP[decision]}>
            <select ref={first} value={decision} onChange={(e) => setDecision(e.target.value as RuleDecision)}>
              {DECISIONS.map((d) => (
                <option key={d} value={d}>
                  {d}
                </option>
              ))}
            </select>
          </Field>
          <Field label="Tool" hint="As a thread shows it: bash, write_file, spawn_agent…">
            <input value={tool} onChange={(e) => setTool(e.target.value)} autoComplete="off" spellCheck={false} />
          </Field>
        </div>
        {bash && (
          <Field
            label="Command"
            error={words && "problem" in words ? words.problem : undefined}
            hint="The words a command begins with, such as git push. Leave it empty to cover every bash call."
          >
            <input
              className="mono"
              value={command}
              onChange={(e) => setCommand(e.target.value)}
              autoComplete="off"
              spellCheck={false}
            />
          </Field>
        )}
        <Field
          label="Reason"
          error={reasonProblem(reason) ?? undefined}
          hint={`One line, at most ${REASON_MAX} characters. The person sees it when a call waits; the agent, when one is refused.`}
        >
          <input value={reason} onChange={(e) => setReason(e.target.value)} autoComplete="off" />
        </Field>
        <p className="small knowledge-rule-effect"><strong>When saved:</strong> {decision === "ask" ? "Ask for approval before" : decision === "deny" ? "Block" : "Allow without asking for approval:"} {bash && command.trim() ? <code>bash commands beginning with {command.trim()}</code> : <>every <code>{tool.trim() || "selected tool"}</code> call</>}. Applies to this whole team.</p>
        {full && <p className="small state-warn">The team keeps at most {listing.cap} rules: remove one first.</p>}
        {add.error && <ErrorNote error={add.error} what={`team ${team}'s rules`} />}
        <button type="submit" disabled={!made || "problem" in made || full || add.isPending}>
          {add.isPending ? "Adding…" : "Add rule"}
        </button>
      </form>
      </details>
    </section>
  );
}
