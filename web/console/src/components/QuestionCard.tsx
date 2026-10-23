import { useId, useState } from "react";
import { MessageCircleQuestionMark } from "lucide-react";
import { STROKE } from "./Glyphs";
import { OTHER_CHARS, shownOptions, type Answer, type Question } from "../questions";

interface Pick { choices: string[]; other: boolean; text: string }
const none: Pick = { choices: [], other: false, text: "" };
const answered = (p: Pick) => p.choices.length > 0 || (p.other && !!p.text.trim());

/** A question the agent asked (the `ask` tool) takes the composer's place,
 * as an approval does: each question with its options, the recommended one
 * first, and Other for a typed answer. Submit sends once every question has
 * an answer; Decline sends none. */
export function QuestionCard({
  questions,
  count,
  busy,
  onAnswer,
  onDecline,
}: {
  questions: Question[];
  count: number;
  busy: boolean;
  onAnswer: (answers: Answer[]) => void;
  onDecline: () => void;
}) {
  const id = useId();
  const [picks, setPicks] = useState<Record<string, Pick>>({});
  const pick = (q: Question) => picks[q.id] ?? none;
  const set = (q: Question, next: Pick) => setPicks(p => ({ ...p, [q.id]: next }));
  const choose = (q: Question, label: string) => {
    const p = pick(q);
    if (!q.multi) return set(q, { ...p, choices: [label], other: false });
    const choices = p.choices.includes(label) ? p.choices.filter(c => c !== label) : [...p.choices, label];
    // Picked in the order the card shows them, whatever order they were clicked.
    set(q, { ...p, choices: shownOptions(q).map(o => o.label).filter(l => choices.includes(l)) });
  };
  const other = (q: Question) => {
    const p = pick(q);
    set(q, q.multi ? { ...p, other: !p.other } : { ...p, choices: [], other: true });
  };
  const ready = questions.every(q => answered(pick(q)));
  const submit = () => onAnswer(questions.map(q => {
    const p = pick(q);
    return { id: q.id, choices: p.choices, other: p.other && p.text.trim() ? p.text : null };
  }));
  return (
    <section className="composer approval question-card" aria-labelledby={id}>
      <div className="approval-head">
        <MessageCircleQuestionMark size={15} strokeWidth={STROKE} aria-hidden="true" />
        <span id={id}>{questions.length > 1 ? `${questions.length} questions` : "Question"}</span>
        {count > 1 && <span className="approval-count">1 of {count}</span>}
      </div>
      <div className="question-list">{questions.map(q => {
        const p = pick(q), type = q.multi ? "checkbox" : "radio", name = `${id}-${q.id}`;
        return <fieldset key={q.id} className="question">
          <legend><span className="question-header">{q.header}</span><span className="question-text">{q.question}</span></legend>
          {q.multi && <p className="small dim">Pick any that apply.</p>}
          {shownOptions(q).map(o => <label key={o.label} className="question-option">
            <input type={type} name={name} checked={p.choices.includes(o.label)} disabled={busy} onChange={() => choose(q, o.label)} />
            <span className="question-option-body">
              <span className="question-option-label">{o.label}{o.recommended && <span className="tag">Recommended</span>}</span>
              <span className="question-option-description">{o.description}</span>
            </span>
          </label>)}
          <label className="question-option">
            <input type={type} name={name} checked={p.other} disabled={busy} onChange={() => other(q)} />
            <span className="question-option-body">
              <span className="question-option-label">Other…</span>
              <span className="question-option-description">Type your own answer</span>
            </span>
          </label>
          {p.other && <textarea
            className="question-other"
            aria-label={`Your answer: ${q.question}`}
            value={p.text}
            maxLength={OTHER_CHARS}
            rows={4}
            disabled={busy}
            autoFocus
            onChange={e => set(q, { ...p, text: e.target.value })}
          />}
        </fieldset>;
      })}</div>
      <div className="approval-actions">
        <button type="button" className="secondary small" disabled={busy} onClick={onDecline}>
          Decline
        </button>
        <button type="button" className="small" disabled={busy || !ready} onClick={submit}>
          Submit
        </button>
      </div>
    </section>
  );
}
