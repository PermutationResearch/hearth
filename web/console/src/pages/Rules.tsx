import { useState } from "react";
import { useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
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
    <>
      <div className="page-head">
        <div>
          <h1>Approval rules</h1>
          <p className="sub">{membership?.name ?? team}</p>
        </div>
      </div>
      <p className="dim">
        Every tool call of this team's threads is decided with these rules before its thread's mode: a deny refuses
        it, an ask holds it for the thread's starter even in auto, and an allow lets it run without waiting in ask.
        Deny beats ask and ask beats allow; a tool that leaves the machine always waits. A change applies from each
        thread's next call.{!canWrite && " Team admins write them."}
      </p>
      <section className="card" aria-labelledby="rules-list">
        <h2 id="rules-list">Rules</h2>
        {rules.error != null && <ErrorNote error={rules.error} what={`team ${team}'s rules`} />}
        {rules.isPending && !rules.error && <p role="status">Loading rules…</p>}
        {rules.data && <RuleTable team={team} listing={rules.data} canWrite={canWrite} />}
      </section>
      {canWrite && rules.data && <AddRule team={team} listing={rules.data} />}
    </>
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
      <p className="dim small">
        A rule guards against mistakes; it is not a security boundary. It matches a command's text, so a script the
        agent wrote, a variable or another interpreter can still run what a deny names. Machines hold no credentials,
        a tool that leaves the machine always waits, and every command is journaled.
      </p>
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
            <select value={decision} onChange={(e) => setDecision(e.target.value as RuleDecision)}>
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
        {full && <p className="small state-warn">The team keeps at most {listing.cap} rules: remove one first.</p>}
        {add.error && <ErrorNote error={add.error} what={`team ${team}'s rules`} />}
        <button type="submit" disabled={!made || "problem" in made || full || add.isPending}>
          {add.isPending ? "Adding…" : "Add rule"}
        </button>
      </form>
    </section>
  );
}
