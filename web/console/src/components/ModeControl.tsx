import { ChevronDown, Lock, Sparkles } from "lucide-react";
import type { ThreadMode } from "../types";
import { STROKE } from "./Glyphs";

/** The mode as a ghost control (T3 Code's): Auto runs work inside the
 * machine without asking, Ask asks before every change. */
export function ModeControl({
  mode,
  disabled = false,
  onChange,
}: {
  mode: ThreadMode;
  disabled?: boolean;
  onChange: (mode: ThreadMode) => void;
}) {
  return (
    <label className="control">
      {mode === "auto" ? (
        <Sparkles size={15} strokeWidth={STROKE} aria-hidden="true" />
      ) : (
        <Lock size={15} strokeWidth={STROKE} aria-hidden="true" />
      )}
      <span className="visually-hidden">Mode</span>
      <select value={mode} disabled={disabled} onChange={(e) => onChange(e.target.value as ThreadMode)}>
        <option value="auto">Auto</option>
        <option value="ask">Ask</option>
      </select>
      <ChevronDown size={14} strokeWidth={STROKE} aria-hidden="true" />
    </label>
  );
}
