import { CheckCheck, Inbox } from "lucide-react";
import { alertsOn, setAlertsOn } from "../browserAlerts";
import { ConsolePage } from "../components/ConsolePage";
import { useState } from "react";
import { Link } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Filter } from "../components/Filter";
import { ago, readableError } from "../format";
import { useInbox, useReadNotifications } from "../inbox/queries";
import type { HearthNotification, NotificationKind } from "../types";

const KIND: Record<NotificationKind, string> = {
  approval: "decision",
  budget: "budget",
  failed: "failed",
  access: "access",
  done: "done",
  ask_failed: "ask not started",
  routine_paused: "routine paused",
  team_note_proposal: "team note",
  person_note_proposal: "your note",
};

/** What a kind asks of you, as a colour: wait for you, went wrong, done, or a proposal. */
const TONE: Record<NotificationKind, string> = {
  approval: "tone-attention",
  budget: "tone-attention",
  failed: "tone-danger",
  access: "tone-attention",
  done: "tone-ok",
  ask_failed: "tone-danger",
  routine_paused: "tone-attention",
  team_note_proposal: "tone-accent",
  person_note_proposal: "tone-accent",
};

/** Where a notification leads: its thread, its teammate or its routine. */
export function notificationLink(n: HearthNotification): string {
  const team = encodeURIComponent(n.team ?? "");
  // A proposed note is decided where the notes are kept.
  if (n.kind === "team_note_proposal") return `/notes/${team}`;
  if (n.kind === "person_note_proposal") return "/account/notes";
  if (n.thread) return `/threads/${encodeURIComponent(n.thread)}`;
  if (n.teammate) return `/teammates/${team}/${encodeURIComponent(n.teammate)}`;
  if (n.routine && n.routine_machine) return `/machines/${team}/${encodeURIComponent(n.routine_machine)}/threads#routines`;
  return "/inbox";
}

/** What needs or concerns you: decisions agents wait for, threads that
 * failed or ran out of budget, work teammates finished, paused routines. */
export function InboxPage() {
  const [all, setAll] = useState(false);
  const inbox = useInbox(all);
  const read = useReadNotifications();
  const unread = inbox.data?.unread ?? 0;
  return (
    <ConsolePage title="Inbox" area="Account" icon={Inbox} description="Decisions, proposals and updates that need your attention."
      actions={<div className="head-actions"><Filter all={all} onChange={setAll} labels={["Unread", "All"]} name="Show notifications" />{unread > 0 && <button type="button" className="secondary small" disabled={read.isPending} onClick={() => read.mutate(undefined)}>Mark all read</button>}</div>}>
      {inbox.error && <ErrorNote error={inbox.error} what="your notifications" />}
      {read.error && <ErrorNote error={read.error} what="your notifications" />}
      {inbox.isPending && <p role="status">Loading…</p>}
      {inbox.data && inbox.data.items.length === 0 && (
        <div className="card empty-state">
          <CheckCheck size={22} strokeWidth={1.5} aria-hidden="true" />
          <strong>{all ? "Nothing yet" : "You're all caught up"}</strong>
          <p>{all ? "Decisions, proposals and finished work will show up here." : "Nothing needs you right now."}</p>
        </div>
      )}
      {inbox.data && inbox.data.items.length > 0 && (
        <section aria-label="Notifications">
          <ul className="rows boxed inbox">
            {inbox.data.items.map((n) => (
              <li key={n.id} className={n.read_at_unix == null ? "linked unread" : "linked"}>
                <div className="row-main">
                  <div className="row-title">
                    <span className={`chip dot ${TONE[n.kind]}`}>{KIND[n.kind]}</span>
                    <Link className="row-name" to={notificationLink(n)} onClick={() => n.read_at_unix == null && read.mutate([n.id])}>
                      {n.title}
                    </Link>
                    {n.read_at_unix == null && <span className="visually-hidden"> (unread)</span>}
                  </div>
                  {n.body && <p className="row-text" title={n.body}>{readableError(n.body).message}</p>}
                </div>
                <div className="row-side">
                  {n.team && <span>{n.team}</span>}
                  <span>{ago(n.created_at_unix)}</span>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
      <BrowserAlerts />
    </ConsolePage>
  );
}

/** Opt in to browser notifications while a Hearth tab is open: no push
 * service, nothing leaves this installation (TM-D10). */
function BrowserAlerts() {
  const supported = typeof Notification !== "undefined";
  const [on, setOn] = useState(alertsOn);
  const [blocked, setBlocked] = useState(false);
  if (!supported) return null;
  async function toggle(next: boolean) {
    if (next && Notification.permission !== "granted") {
      if ((await Notification.requestPermission()) !== "granted") {
        setBlocked(true);
        return;
      }
    }
    setAlertsOn(next);
    setBlocked(false);
    setOn(next);
  }
  return (
    <p className="small dim inbox-alerts">
      <label className="check">
        <input type="checkbox" checked={on} onChange={(e) => void toggle(e.target.checked)} />
        <span>Also show them as browser notifications while Hearth is open</span>
      </label>
      {blocked && <span className="dim"> The browser blocked notifications for this site.</span>}
    </p>
  );
}
