import { ArrowUp, Square } from "lucide-react";
import { type FormEvent, type KeyboardEvent, useId, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { ModeControl } from "../components/ModeControl";
import { useTeammates } from "../queries";
import { acceptsMessages, commandOf } from "../threads";
import type { Thread, ThreadMode } from "../types";
import { ExecutionContext } from "./ExecutionContext";
import { FilePicker } from "./FilePicker";

const MENTION_QUERY = /(?:^|\s)@([a-z0-9-]*)$/;
const MENTION_PREFIX = /^\s*@[a-z]/;
const TRAILING_MENTION = /@[a-z0-9-]*$/;
const TRAILING_WHITESPACE = /\s$/;

/** The handle being typed at the end of the message: `rev` of "ask @rev".
 * Handles that open a message address it to teammates; one in passing asks
 * them too (TM-D8). */
function typingMention(text: string): string | null {
  const m = MENTION_QUERY.exec(text);
  return m ? m[1] : null;
}

/** The composer (C2-D5): Enter sends, Shift+Enter starts a new line, Stop
 * ends the turn. A message that opens with @handle goes to teammates, so it
 * can be sent while this agent works (TM-D8); typing @ suggests them, and
 * Enter or Tab takes the first. With `onCommand`, a text that opens with `!`
 * runs on the machine as the person while the thread is idle, and the agent
 * reads it on its next turn (docs/plans/person-commands.md). */
export function Composer({
  t,
  text,
  setText,
  files,
  login,
  onSend,
  onCommand,
  onStop,
  onMode,
  modeBusy,
}: {
  t: Thread;
  text: string;
  setText: (text: string) => void;
  files: string[];
  login: string;
  onSend: (text: string) => Promise<unknown>;
  onCommand?: (command: string) => Promise<unknown>;
  onStop: () => void;
  onMode: (mode: ThreadMode) => void;
  modeBusy: boolean;
}) {
  const navigate = useNavigate();
  const [sending, setSending] = useState(false);
  const pending = useRef(false);
  const box = useRef<HTMLTextAreaElement>(null);
  const field = useId();
  const mates = useTeammates(t.team);
  const addressed = MENTION_PREFIX.test(text);
  const busy = t.state === "running" || t.state === "waiting_approval";
  const localUsage = text.trim() === "/usage";
  const command = onCommand ? commandOf(text) : null;
  const open = command !== null ? t.state === "idle" : localUsage || acceptsMessages(t.state) || addressed;
  const typing = typingMention(text);
  const suggestions =
    typing === null
      ? []
      : (mates.data ?? [])
          .map((m) => m.handle)
          .filter((h) => h.startsWith(typing) && h !== typing)
          .slice(0, 5);

  function complete(handle: string) {
    setText(text.replace(TRAILING_MENTION, `@${handle} `));
    box.current?.focus();
  }
  async function send() {
    if (!open || !text.trim() || pending.current) return;
    if (localUsage) {
      navigate(`/usage?team=${encodeURIComponent(t.team)}`);
      setText("");
      return;
    }
    pending.current = true;
    setSending(true);
    try {
      await (command !== null && onCommand ? onCommand(command) : onSend(text));
      setText("");
    } catch {
      // The mutation's error is displayed by Loaded; retain the unsent draft.
    } finally {
      pending.current = false;
      setSending(false);
    }
  }
  function reference(path: string) {
    const start = box.current?.selectionStart ?? text.length;
    const end = box.current?.selectionEnd ?? start;
    // JSON preserves unusual paths; no literal backtick can end the code span
    // and turn an @ in a filename into a teammate mention.
    const token = `\`file:${JSON.stringify(path).replaceAll("`", "\\u0060")}\` `;
    const before = text.slice(0, start);
    const inserted = `${before && !TRAILING_WHITESPACE.test(before) ? " " : ""}${token}`;
    setText(`${before}${inserted}${text.slice(end)}`);
    requestAnimationFrame(() => { box.current?.focus(); box.current?.setSelectionRange(start + inserted.length, start + inserted.length); });
  }
  function onKey(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.nativeEvent.isComposing) return;
    if ((e.key === "Enter" || e.key === "Tab") && !e.shiftKey && suggestions.length > 0) {
      e.preventDefault();
      complete(suggestions[0]);
    } else if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }
  return (
    <form
      className="composer"
      aria-busy={sending}
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        void send();
      }}
    >
      <ExecutionContext t={t} login={login} />
      <label htmlFor={field} className="visually-hidden">
        Message
      </label>
      <textarea
        id={field}
        ref={box}
        rows={2}
        value={text}
        disabled={sending}
        placeholder={busy ? "Working… @handle hands a message to a teammate" : onCommand ? "Ask anything, @handle a teammate, or !command to run it yourself" : "Ask anything, or @handle a teammate"}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={onKey}
      />
      {suggestions.length > 0 && (
        <div className="mentions" role="group" aria-label="Teammates">
          {suggestions.map((h) => (
            <button
              key={h}
              type="button"
              className="quiet small"
              disabled={sending}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => complete(h)}
            >
              @{h}
            </button>
          ))}
        </div>
      )}
      <div className="composer-foot">
        <ModeControl mode={t.mode} disabled={modeBusy} onChange={onMode} />
        <FilePicker files={files} disabled={sending} onPick={reference} onClose={() => box.current?.focus()} />
        <span className="composer-status small dim" role="status">
          {command !== null && (t.state === "idle" ? "Runs on the machine as you; the agent reads it next turn." : "A command runs once the thread is idle.")}
        </span>
        {busy && (
          <button type="button" className="round stop" aria-label="Stop" title="Stop" onClick={onStop}>
            <Square size={11} strokeWidth={0} fill="currentColor" aria-hidden="true" />
          </button>
        )}
        <button type="submit" className="round send" aria-label={command !== null ? "Run" : "Send"} title={command !== null ? "Run" : "Send"} disabled={!open || !text.trim() || sending}>
          <ArrowUp size={16} strokeWidth={2} aria-hidden="true" />
        </button>
      </div>
    </form>
  );
}
