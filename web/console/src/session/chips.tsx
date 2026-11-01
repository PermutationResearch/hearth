import { Hand } from "lucide-react";
import type { ReactNode } from "react";
import { STROKE } from "../components/Glyphs";

/** The number of tints a workstream can take: the eight chart colours. */
export const TONES = 8;

/** A workstream's tint, 1 to 8, the same for the same key everywhere: in the
 * conversation, the side panel and the sidebar. A recognisable colour helps
 * people find a thread again (Borkin et al., 2013). */
export function chipTone(key: string): number {
  // FNV-1a over UTF-16 code units: stable, cheap, well spread for short keys.
  let hash = 0x811c9dc5;
  for (let i = 0; i < key.length; i++) {
    hash ^= key.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return (hash % TONES) + 1;
}

/** A tinted label. The text always says what it is: colour is a second cue,
 * never the only one (Borkin et al., 2015). */
export function Chip({ tone, children, title }: { tone: number; children: ReactNode; title?: string }) {
  return <span className={`chip tone-${tone}`} title={title}>{children}</span>;
}

/** "Waits on you", the one thing that asks for the person's attention: a
 * glyph and words as well as the violet. */
export function WaitsOnYou({ count }: { count?: number }) {
  return (
    <span className="waits-on-you">
      <Hand size={12} strokeWidth={STROKE} aria-hidden="true" />
      {count && count > 1 ? `${count} wait on you` : "waits on you"}
    </span>
  );
}
