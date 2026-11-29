/** Team approval rules in the console (docs/plans/approval-rules.md): how a
 * rule reads, and a command as the words a rule holds. Pure, so it is
 * tested without a browser. */
import type { HeldRule, RuleDecision } from "./types";

/** Characters a rule's reason may hold (the server's limit too). */
export const REASON_MAX = 300;
/** Words a rule's command may hold, and characters per word (the server's too). */
export const WORDS_MAX = 16;
export const WORD_MAX = 100;

export const DECISIONS: RuleDecision[] = ["deny", "ask", "allow"];

/** What each decision does, in a sentence. */
export const DECISION_HELP: Record<RuleDecision, string> = {
  deny: "refuses the call in every mode; no one can approve it, and the agent is told why",
  ask: "holds the call for the thread's starter in every mode, auto included",
  allow: "lets the call run without waiting in ask mode; an outside tool still waits",
};

/** "ask before `git push`", "deny every `debug` call": as the server words it. */
export function ruleSummary(rule: Pick<HeldRule, "decision" | "tool" | "command">): string {
  const verb = rule.decision === "ask" ? "ask before" : rule.decision;
  return rule.command ? `${verb} \`${rule.command.join(" ")}\`` : `${verb} every \`${rule.tool}\` call`;
}

/** A word `sh` takes literally outside quotes, as `hearth rules add` and the
 * server's allow matcher have it. */
const PLAIN = /^[\p{L}\p{N}\-_./:,=+@%]+$/u;
const WHITESPACE = /\s+/;
const CONTROL_WHITESPACE = /[\n\r\t]/;

/** The words of a rule's command, split as `sh` splits plain words, or what
 * is wrong with them. Quotes, globs, operators and variables are refused, so
 * a rule never holds words the person did not mean. */
export function commandWords(text: string): { words: string[] } | { problem: string } {
  const words = text.trim().split(WHITESPACE).filter(Boolean);
  if (words.length === 0) return { problem: "Name at least one word, or leave the command empty." };
  if (words.length > WORDS_MAX) return { problem: `At most ${WORDS_MAX} words.` };
  const odd = words.find((w) => !PLAIN.test(w));
  if (odd) return { problem: `“${odd}” is not a plain word: no quotes, globs, operators or variables.` };
  if (words.some((w) => [...w].length > WORD_MAX)) return { problem: `Each word has at most ${WORD_MAX} characters.` };
  return { words };
}

/** What is wrong with a reason as typed, if anything. */
export function reasonProblem(text: string): string | null {
  const t = text.trim();
  if (CONTROL_WHITESPACE.test(t)) return "Keep the reason to one line.";
  const length = [...t].length;
  if (length > REASON_MAX) return `At most ${REASON_MAX} characters (${length} now).`;
  return null;
}

/** The rule a call's event names, if one held or refused it. */
export function heldRule(value: unknown): HeldRule | undefined {
  if (!value || typeof value !== "object") return undefined;
  const r = value as Record<string, unknown>;
  if (typeof r.id !== "number" || !DECISIONS.includes(r.decision as RuleDecision)) return undefined;
  return {
    id: r.id,
    decision: r.decision as RuleDecision,
    tool: typeof r.tool === "string" ? r.tool : "",
    command: Array.isArray(r.command) ? r.command.map(String) : null,
    reason: typeof r.reason === "string" ? r.reason : "",
  };
}
