/** Questions an agent asks with the `ask` tool, and a person's answers
 * (crates/hearth-control/src/threads/questions.rs keeps the same rules). */
export interface QuestionOption { label: string; description: string; recommended?: boolean }
export interface Question { id: string; header: string; question: string; multi?: boolean; options: QuestionOption[] }
/** One question's answer: the options picked, and what was typed under Other. */
export interface Answer { id: string; choices: string[]; other: string | null }

/** The longest answer typed under Other. */
export const OTHER_CHARS = 4000;

const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
const text = (v: unknown, max: number): v is string => typeof v === "string" && !!v.trim() && [...v].length <= max;
const only = (v: Record<string, unknown>, keys: string[]) => Object.keys(v).every(k => keys.includes(k));

/** The questions in an `ask` call's arguments, or null for any shape the
 * server would not have let wait. */
export function questionsFrom(args: unknown): Question[] | null {
  if (!record(args) || !only(args, ["questions"]) || !Array.isArray(args.questions)) return null;
  const qs = args.questions;
  if (qs.length < 1 || qs.length > 4) return null;
  const ids = new Set<string>();
  const ok = qs.every(q => {
    if (!record(q) || !only(q, ["id", "header", "question", "multi", "options"])) return false;
    if (!text(q.id, 40) || ids.has(q.id) || !text(q.header, 24) || !text(q.question, 300)) return false;
    ids.add(q.id);
    if (q.multi !== undefined && typeof q.multi !== "boolean") return false;
    if (!Array.isArray(q.options) || q.options.length < 2 || q.options.length > 4) return false;
    const labels = new Set<string>();
    const fine = q.options.every(o => {
      if (!record(o) || !only(o, ["label", "description", "recommended"])) return false;
      if (!text(o.label, 60) || !text(o.description, 300)) return false;
      const key = o.label.trim().toLowerCase();
      if (labels.has(key) || key === "other") return false;
      labels.add(key);
      return o.recommended === undefined || typeof o.recommended === "boolean";
    });
    return fine && q.options.filter(o => record(o) && o.recommended === true).length <= 1;
  });
  return ok ? (qs as Question[]) : null;
}

/** A question's options as the card shows them: the recommended one first,
 * the rest in the agent's order. */
export function shownOptions(q: Question): QuestionOption[] {
  return [...q.options.filter(o => o.recommended), ...q.options.filter(o => !o.recommended)];
}
