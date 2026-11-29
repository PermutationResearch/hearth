import type { RuleDecision } from "./types";

const JSON_FENCE = /^```(?:json)?\s*([\s\S]*?)\s*```$/;

export type KnowledgeKind = "note" | "skill" | "rule";
export type KnowledgeDraft = { kind: "note"; text: string }
  | { kind: "skill"; name: string; description: string; body: string }
  | { kind: "rule"; decision: RuleDecision; tool: string; command: string; reason: string };

const shapes = {
  note: '{"text":"One factual note or preference, one line, at most 300 characters"}',
  skill: '{"name":"lowercase-hyphen-name","description":"When to use it, one line, at most 200 characters","body":"A clear procedure, at most 20000 characters"}',
  rule: '{"decision":"ask, deny, or allow","tool":"bash or another exact Hearth tool name","command":"For bash only: literal command prefix such as git push; otherwise empty","reason":"One short line explaining the rule"}',
};

/** A user-request template for a normal, durable Ask-mode conversation. */
export function knowledgePrompt(kind: KnowledgeKind, intent: string, scope: string): string {
  return `Help a person draft a Hearth ${kind} for ${scope}. Return only one JSON object with this shape:
${shapes[kind]}
` +
    `Draft text only. Do not use tools, inspect files, change settings, or propose notes using a tool. Do not claim facts, procedures or rules were verified. ` +
    (kind === "rule" ? "Prefer ask for an approval preference. Never widen a command beyond the person's stated intent. A blank command covers ALL calls of that tool; avoid it unless explicitly requested. " : "Preserve the person's intent without inventing project facts. ") +
    `The person will review and edit before saving. Their request is:
${JSON.stringify(intent)}`;
}

/** Generated text is data, never code. Existing save forms enforce limits. */
export function readKnowledgeDraft(kind: KnowledgeKind, text: string): KnowledgeDraft | null {
  try {
    const fenced = text.trim().match(JSON_FENCE);
    const value: unknown = JSON.parse(fenced ? fenced[1] : text);
    if (!value || typeof value !== "object" || Array.isArray(value)) return null;
    const v = value as Record<string, unknown>;
    const strings = (...keys: string[]) => keys.every(key => typeof v[key] === "string");
    if (kind === "note" && strings("text")) return { kind, text: v.text as string };
    if (kind === "skill" && strings("name", "description", "body"))
      return { kind, name: v.name as string, description: v.description as string, body: v.body as string };
    if (kind === "rule" && strings("tool", "command", "reason") && ["ask", "deny", "allow"].includes(String(v.decision)))
      return { kind, decision: v.decision as RuleDecision, tool: v.tool as string, command: v.command as string, reason: v.reason as string };
  } catch { /* An unreadable reply stays in its conversation for review. */ }
  return null;
}
