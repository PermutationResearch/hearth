import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { STROKE } from "./Glyphs";

/** A button that copies `text`, and shows a check for a moment: an icon,
 * or an icon and a word when `visible` names it. */
export function CopyButton({ text, label, visible }: { text: string; label: string; visible?: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className={visible ? "ghost tiny" : "icon-button small"}
      aria-label={copied ? "Copied" : label}
      title={copied ? "Copied" : label}
      onClick={() =>
        navigator.clipboard?.writeText(text).then(
          () => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          },
          () => setCopied(false),
        )
      }
    >
      {copied ? <Check size={13} strokeWidth={STROKE} aria-hidden="true" /> : <Copy size={13} strokeWidth={STROKE} className="copy-symbol" aria-hidden="true" />}
      {visible && (copied ? "Copied" : visible)}
    </button>
  );
}
