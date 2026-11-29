import { useEffect, useRef } from "react";
import type { ThreadEvent } from "../types";
import { exportProfile, parseProfile, type UiProfile } from "./profile";
import type { DescribeWorkspace } from "./ProfileEditor";

const JSON_FENCE = /^```(?:json)?\s*\n([\s\S]*?)\n```$/;

interface Pending {
  id: string;
  text: string;
  after: number;
  person: string;
  accepted: boolean;
  resolve: (profile: UiProfile) => void;
  reject: (error: Error) => void;
  detach: () => void;
}

function candidate(events: ThreadEvent[], pending: Pending): UiProfile | Error | null {
  const message = events.find(event => event.seq > pending.after && event.kind === "user.message" && event.actor_user === pending.person && event.payload.text === pending.text);
  if (!message) return null;
  let started = false;
  let reply = "";
  for (const event of events) {
    if (event.seq <= message.seq) continue;
    if (event.kind === "user.message") return new Error("Another user message arrived before this layout request finished. Request a new preview.");
    if (event.kind === "turn.started") started = true;
    if (started && event.kind === "assistant.message" && typeof event.payload.text === "string") reply = event.payload.text;
    if (["turn.failed", "turn.cancelled", "turn.stopped"].includes(event.kind)) return new Error("The layout request did not complete. Its recorded result remains in the conversation.");
    if (event.kind === "turn.completed") {
      if (!started || !reply.trim()) return new Error("The completed turn did not contain a recorded layout response.");
      const source = reply.trim().replace(JSON_FENCE, "$1");
      try {
        const envelope: unknown = JSON.parse(source);
        if (!envelope || typeof envelope !== "object" || Array.isArray(envelope) || Object.keys(envelope).sort().join(",") !== "profile,requestId") throw new Error("Expected exactly one layout response envelope.");
        const result = envelope as { requestId?: unknown; profile?: unknown };
        if (result.requestId !== pending.id) throw new Error("The layout response does not match this request.");
        return parseProfile(result.profile);
      } catch (cause) { return cause instanceof Error ? cause : new Error("Could not validate the layout response."); }
    }
  }
  return null;
}

function prompt(id: string, description: string, current: UiProfile): string {
  return [
    `Hearth interface design request ${id}. This is a visible, metered request in this thread.`,
    "Design presentation only; do not run tools, modify files, change provider, permissions, machine access or payment policy.",
    `Return exactly one JSON object with keys requestId and profile. requestId must be ${JSON.stringify(id)}. Do not apply the profile.`,
    "profile schema: schemaVersion:1; id matching ^[a-z0-9][a-z0-9-]{0,63}$; name nonempty <=100 characters; layout tree; appearance; renderers. No extra fields.",
    "layout nodes: {kind:'slot',slot,weight?} or {kind:'row'|'column'|'tabs'|'drawer',children,weight?}. Slots: conversation, composer, artifacts, changes, usage, tool-details. Slots unique; conversation and composer required outside tabs/drawers. tabs/drawers contain direct slot children only. Weight >0 and <=100; maximum depth8 and40 nodes.",
    "appearance:{palette:'graphite'|'paper',density:'comfortable'|'compact',replyWidth:integer480..1600}; renderers:{tool:'expanded'|'compact',messages:'plain'|'bubbles',artifact:'inline'|'panel'}. Use an artifacts slot when selecting panel artifacts.",
    `Current profile:\n${exportProfile(current)}`,
    `Requested presentation: ${JSON.stringify(description)}`,
  ].join("\n\n");
}

/** Await a correlated recorded model turn on the existing session's single journal stream. */
export function useProfileAuthoring({ thread, person, events, enabled, send }: {
  thread: string; person: string; events: ThreadEvent[]; enabled: boolean; send: (text: string) => Promise<unknown>;
}): DescribeWorkspace | undefined {
  const pending = useRef<Pending | null>(null);
  const latest = useRef(events);
  latest.current = events;
  function finish(waiter: Pending, result: UiProfile | Error) {
    if (pending.current !== waiter) return;
    pending.current = null;
    waiter.detach();
    if (result instanceof Error) waiter.reject(result); else waiter.resolve(result);
  }
  function scan() {
    const waiter = pending.current;
    if (!waiter?.accepted) return;
    const result = candidate(latest.current, waiter);
    if (result) finish(waiter, result);
  }
  useEffect(() => { scan(); }, [events]);
  useEffect(() => () => {
    const waiter = pending.current;
    if (waiter) finish(waiter, new Error("The conversation closed. The visible model request may continue, but this preview was abandoned."));
  }, [thread, person]);

  if (!enabled) return undefined;
  return (description, current, signal) => {
    if (pending.current) return Promise.reject(new Error("A layout request is already awaiting its recorded result."));
    if (!description.trim() || description.length > 5000) return Promise.reject(new Error("Describe the workspace in 1–5000 characters."));
    const id = crypto.randomUUID();
    const text = prompt(id, description, current);
    return new Promise<UiProfile>((resolve, reject) => {
      const waiter: Pending = { id, text, after: latest.current.at(-1)?.seq ?? 0, person, accepted: false, resolve, reject, detach: () => {} };
      const abort = () => finish(waiter, new Error("Preview waiting stopped. The visible model request remains in the conversation."));
      signal?.addEventListener("abort", abort, { once: true });
      waiter.detach = () => signal?.removeEventListener("abort", abort);
      pending.current = waiter;
      if (signal?.aborted) { abort(); return; }
      void send(text).then(() => {
        if (pending.current !== waiter) return;
        waiter.accepted = true;
        scan();
      }, cause => finish(waiter, cause instanceof Error ? cause : new Error("The model request was not accepted.")));
    });
  };
}
