import { useState } from "react";
import { Link } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { ago } from "../format";
import { useInbox, useReadNotifications } from "../queries";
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

export const ALERTS_KEY = "hearth.alerts";

/** Whether this browser should show notifications as they arrive. */
export function alertsOn(): boolean {
  try {
    return (
      localStorage.getItem(ALERTS_KEY) === "on" &&
      typeof Notification !== "undefined" &&
      Notification.permission === "granted"
    );
  } catch {
    return false;
  }
}

/** What needs or concerns you: decisions agents wait for, threads that
 * failed or ran out of budget, work teammates finished, paused routines. */
export function InboxPage() {
  const [all, setAll] = useState(false);
  const inbox = useInbox(all);
  const read = useReadNotifications();
  const unread = inbox.data?.unread ?? 0;
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Inbox</h1>
          <p className="sub">
            Decisions agents wait for, notes they propose, threads that failed or ran out of budget, work teammates
            finished for you, and routines Hearth paused.
          </p>
        </div>
        <div className="head-actions">
          <label className="inline-form small">
            <input type="checkbox" checked={all} onChange={(e) => setAll(e.target.checked)} /> Show read
          </label>
          {unread > 0 && (
            <button type="button" className="secondary" disabled={read.isPending} onClick={() => read.mutate(undefined)}>
              Mark all read
            </button>
          )}
        </div>
      </div>
      <BrowserAlerts />
      {inbox.error && <ErrorNote error={inbox.error} what="your notifications" />}
      {read.error && <ErrorNote error={read.error} what="your notifications" />}
      {inbox.isPending && <p role="status">Loading…</p>}
      {inbox.data && inbox.data.items.length === 0 && (
        <p className="dim empty">{all ? "Nothing yet." : "Nothing needs you."}</p>
      )}
      {inbox.data && inbox.data.items.length > 0 && (
        <section className="card" aria-label="Notifications">
          <ul className="task-list inbox">
            {inbox.data.items.map((n) => (
              <li key={n.id} className={n.read_at_unix == null ? "unread" : undefined}>
                <span className="tag">{KIND[n.kind]}</span>{" "}
                <Link to={notificationLink(n)} onClick={() => n.read_at_unix == null && read.mutate([n.id])}>
                  {n.title}
                </Link>
                {n.read_at_unix == null && <span className="visually-hidden"> (unread)</span>}
                {n.body && <div className="small">{n.body}</div>}
                <div className="dim small">
                  {n.team && `${n.team} · `}
                  {ago(n.created_at_unix)}
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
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
    try {
      localStorage.setItem(ALERTS_KEY, next ? "on" : "off");
    } catch {
      // Private windows may refuse storage; the choice lasts this page only.
    }
    setBlocked(false);
    setOn(next);
  }
  return (
    <p className="small">
      <label className="check">
        <input type="checkbox" checked={on} onChange={(e) => void toggle(e.target.checked)} />
        <span>Also show them as browser notifications while Hearth is open</span>
      </label>
      {blocked && <span className="dim"> The browser blocked notifications for this site.</span>}
    </p>
  );
}
