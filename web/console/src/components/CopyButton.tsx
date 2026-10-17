import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { STROKE } from "./Glyphs";

/** An icon button that copies `text`, and shows a check for a moment. */
export function CopyButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="icon-button small"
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
      {copied ? <Check size={13} strokeWidth={STROKE} aria-hidden="true" /> : <Copy size={13} strokeWidth={STROKE} aria-hidden="true" />}
    </button>
  );
}
