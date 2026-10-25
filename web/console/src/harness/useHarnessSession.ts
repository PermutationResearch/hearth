import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo } from "react";
import { keys, useMachine, useMe, useThreadActions } from "../queries";
import { can } from "../roles";
import { lastSeq, latestChanges, pendingCalls, timeline } from "../threads";
import type { Thread } from "../types";
import { useThreadEvents } from "../useThreadEvents";

/** One durable session controller, independent of its chosen presentation. */
export function useHarnessSession(thread: Thread) {
  const machine = useMachine(thread.team, thread.machine ?? "");
  const me = useMe();
  const edit = can(machine.data?.my_role, "steer");
  const steer = edit && me.data?.user.id === thread.started_by;
  const events = useThreadEvents(thread.id);
  const actions = useThreadActions(thread.id);
  const queryClient = useQueryClient();
  const newest = lastSeq(events.live);
  useEffect(() => {
    if (newest > thread.last_seq) void queryClient.invalidateQueries({ queryKey: keys.thread(thread.id) });
  }, [newest, thread.last_seq, thread.id, queryClient]);
  useEffect(() => {
    void queryClient.invalidateQueries({ queryKey: keys.teamThreads(thread.team) });
  }, [thread.state, thread.team, queryClient]);
  const all = useMemo(() => timeline(events.live.events), [events.live.events]);
  const waiting = useMemo(() => pendingCalls(all), [all]);
  const changes = useMemo(() => latestChanges(events.live.events), [events.live.events]);
  return { ...events, historyError: events.error, me, edit, steer, actions, newest, all, waiting, changes };
}
