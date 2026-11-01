import { CircleDot, Hand, Wifi, WifiOff } from "lucide-react";
import { useMemo } from "react";
import { STROKE, StatusGlyph } from "../components/Glyphs";
import { compactTokens } from "../format";
import { contextFrom } from "../telemetry";
import { THREAD_STATE } from "../threads";
import type { Thread, ThreadEvent } from "../types";

/** A quiet line under the composer: what waits on the person, the thread's
 * state, how full the last request was, the tokens spent and whether the
 * view is live. Passive awareness, not interruption (Iqbal & Horvitz, 2010;
 * Mark et al., 2008): it never moves focus, plays nothing and is not a live
 * region; only "waits on you" takes the accent. */
export function StatusBar({ t, events, waiting, connected }: {
  t: Thread;
  events: ThreadEvent[];
  /** Approvals and questions in this thread plus subagents waiting on the person. */
  waiting: number;
  connected: boolean;
}) {
  const context = useMemo(() => contextFrom(events), [events]);
  const input = context.measured ?? context.context?.input_estimate ?? null;
  const capacity = context.context?.capacity ?? null;
  const share = input !== null && capacity ? Math.min(100, Math.round((input / capacity) * 100)) : null;
  return (
    <div className="session-status" aria-label="Thread status">
      {waiting > 0 ? (
        <span className="status-item waiting">
          <Hand size={13} strokeWidth={STROKE} aria-hidden="true" />
          {waiting === 1 ? "1 waits on you" : `${waiting} wait on you`}
        </span>
      ) : (
        <span className="status-item">
          <CircleDot size={13} strokeWidth={STROKE} aria-hidden="true" />
          Nothing waits on you
        </span>
      )}
      <span className="status-item">
        <StatusGlyph state={t.state} />
        {THREAD_STATE[t.state].label}
      </span>
      {share !== null && (
        <span className="status-item" title={`${input?.toLocaleString()} of ${capacity?.toLocaleString()} tokens in the last request`}>
          <span className="status-meter" aria-hidden="true"><span style={{ width: `${share}%` }} /></span>
          Context {share}%
        </span>
      )}
      <span className="status-item">{compactTokens(t.tokens_used)} tokens</span>
      <span className="status-item status-end">
        {connected ? <Wifi size={13} strokeWidth={STROKE} aria-hidden="true" /> : <WifiOff size={13} strokeWidth={STROKE} aria-hidden="true" />}
        {connected ? "Live" : "Reconnecting…"}
      </span>
    </div>
  );
}
