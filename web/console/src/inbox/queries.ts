import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "../api";
import { keys } from "../queryKeys";
import type { Inbox } from "../types";

/** The person's notifications; the count stays fresh by polling. */
export function useInbox(all = false) {
  return useQuery({
    queryKey: keys.inboxPage(all),
    queryFn: () => api.get<Inbox>(`/api/v1/me/notifications${all ? "?all=true" : ""}`),
    refetchInterval: 20_000,
  });
}

/** Mark these notifications read, or all of them. */
export function useReadNotifications() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (ids?: number[]) => api.post<{ read: number }>("/api/v1/me/notifications/read", ids ? { ids } : {}),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.inbox }),
  });
}
