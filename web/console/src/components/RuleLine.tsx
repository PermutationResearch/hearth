import { Link } from "react-router";
import type { HeldRule } from "../types";

/** What a rule matches: "ask before `git push`", "deny every `debug` call". */
export function RuleMatch({ rule }: { rule: Pick<HeldRule, "decision" | "tool" | "command"> }) {
  const verb = rule.decision === "ask" ? "ask before" : rule.decision;
  return rule.command ? (
    <>
      {verb} <span className="mono">{rule.command.join(" ")}</span>
    </>
  ) : (
    <>
      {verb} every <span className="mono">{rule.tool}</span> call
    </>
  );
}

/** The team's rule that held or refused a call, as a thread shows it, with
 * its reason. The rule links to the team's rules page. */
export function RuleLine({
  rule,
  verb,
  team,
  className = "work-note",
}: {
  rule: HeldRule;
  verb: "Held" | "Refused";
  team: string;
  className?: string;
}) {
  return (
    <p className={className}>
      {verb} by the team's <Link to={`/rules/${encodeURIComponent(team)}`}>rule #{rule.id}</Link> (
      <RuleMatch rule={rule} />
      ): {rule.reason}
    </p>
  );
}
