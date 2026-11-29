import { ChevronDown, ChevronUp, X } from "lucide-react";
import { type RefObject, useEffect, useMemo, useState } from "react";
import { conversationMatches, type Item } from "../threads";
import { STROKE } from "./Glyphs";

const WHITESPACE = /\s+/g;

/** One matching journal entry per result. Live text joins the same search;
 * counts are explicitly partial until the stored replay has caught up. */
export function ConversationFind({ items, streaming, list, complete, error, query, onQuery, onClose }: {
  items: Item[];
  streaming: string;
  list: RefObject<HTMLOListElement | null>;
  complete: boolean;
  error: string | null;
  query: string;
  onQuery: (query: string) => void;
  onClose: () => void;
}) {
  const matches = useMemo(() => conversationMatches(items, streaming, query), [items, streaming, query]);
  const [chosen, setChosen] = useState<string | null>(null);
  const found = matches.findIndex((m) => m.key === chosen);
  const index = found < 0 ? 0 : found;
  const selected = matches[index];
  useEffect(() => {
    const root = list.current;
    if (!root) return;
    const entries = [...root.querySelectorAll<HTMLElement>("[data-search-key]")];
    const entry = entries.find((e) => e.dataset.searchKey === selected?.key);
    if (!entry) return;
    entry.dataset.searchCurrent = "true";
    // A tool result or verification output can be inside closed disclosures.
    for (const details of entry.querySelectorAll("details")) details.open = true;
    entry.scrollIntoView?.({ block: "center" });
    return () => { delete entry.dataset.searchCurrent; };
  }, [list, selected?.key, query]);
  const step = (direction: number) => {
    if (matches.length) setChosen(matches[(index + direction + matches.length) % matches.length].key);
  };
  const trimmed = query.trim();
  return (
    <section className="conversation-find" aria-label="Find in conversation">
      <div className="find-controls">
        <input
          type="search" aria-label="Find in conversation" placeholder="Find in conversation"
          autoFocus value={query} maxLength={500}
          onChange={(e) => { onQuery(e.target.value); setChosen(null); }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === "Escape") { e.preventDefault(); onClose(); }
            if (e.key === "Enter") { e.preventDefault(); step(e.shiftKey ? -1 : 1); }
          }}
        />
        <span className="find-count small" role="status">
          {trimmed ? matches.length ? `${index + 1} of ${matches.length} matching entries` : complete && !error ? "No matches" : "No matches received yet" : "Search messages and tool output"}
        </span>
        <button type="button" className="icon-button" aria-label="Previous match" disabled={!matches.length} onClick={() => step(-1)}>
          <ChevronUp size={16} strokeWidth={STROKE} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button" aria-label="Next match" disabled={!matches.length} onClick={() => step(1)}>
          <ChevronDown size={16} strokeWidth={STROKE} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button" aria-label="Close find" onClick={onClose}>
          <X size={16} strokeWidth={STROKE} aria-hidden="true" />
        </button>
      </div>
      {error ? <p className="small error" role="alert">{error}</p> : !complete ? (
        <p className="small dim" role="status">Loading stored history; matches in received entries only.</p>
      ) : <p className="small dim">Stored history and the live reply. One result per matching entry.</p>}
      {selected && <p className="find-excerpt small">{excerpt(selected.text, trimmed)}</p>}
    </section>
  );
}

function excerpt(text: string, query: string): string {
  const at = Math.max(0, text.toLocaleLowerCase().indexOf(query.toLocaleLowerCase()));
  const start = Math.max(0, at - 35);
  return `${start ? "…" : ""}${text.slice(start, start + 150).replace(WHITESPACE, " ")}${text.length > start + 150 ? "…" : ""}`;
}
