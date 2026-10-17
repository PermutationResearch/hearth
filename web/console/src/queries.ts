import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "./api";
import type {
  AuditFilter,
  AuditPage,
  Certificate,
  Grant,
  Image,
  Machine,
  MachineRole,
  Me,
  Member,
  SessionInfo,
  TeamRole,
} from "./types";

export const keys = {
  me: ["me"] as const,
  images: ["images"] as const,
  machines: (team: string) => ["machines", team] as const,
  machine: (team: string, name: string) => ["machine", team, name] as const,
  grants: (team: string, name: string) => ["grants", team, name] as const,
  audit: (team: string, machine: string) => ["audit", team, machine] as const,
  auditLog: (team: string, filter: AuditFilter) => ["audit-log", team, filter] as const,
  members: (team: string) => ["members", team] as const,
  sessions: ["sessions"] as const,
  certificates: ["certificates"] as const,
};

/** The audit endpoint for one page: filters left out when empty, `before`
 * from the previous page's `next_before`. */
export function auditPath(team: string, filter: AuditFilter, before?: number, limit = 50): string {
  const q = new URLSearchParams();
  if (filter.machine?.trim()) q.set("machine", filter.machine.trim());
  if (filter.actor?.trim()) q.set("actor", filter.actor.trim());
  if (filter.outcome) q.set("outcome", filter.outcome);
  if (before !== undefined) q.set("before", String(before));
  q.set("limit", String(limit));
  return `/api/v1/teams/${p(team)}/audit?${q}`;
}

const machinesPath = (team: string) => `/api/v1/teams/${p(team)}/machines`;
const machinePath = (team: string, name: string) => `${machinesPath(team)}/${p(name)}`;

/** Poll faster while something is booting, so the page settles by itself. */
const pollEvery = (busy: boolean) => (busy ? 2000 : 15000);

export function useMe() {
  return useQuery({ queryKey: keys.me, queryFn: () => api.get<Me>("/api/v1/me"), staleTime: 60_000 });
}

export function useImages(enabled: boolean) {
  return useQuery({ queryKey: keys.images, queryFn: () => api.get<Image[]>("/api/v1/images"), enabled });
}

export function useMachines(team: string) {
  return useQuery({
    queryKey: keys.machines(team),
    queryFn: () => api.get<Machine[]>(machinesPath(team)),
    refetchInterval: (q) => pollEvery(q.state.data?.some((m) => m.state === "creating") ?? false),
  });
}

export function useMachine(team: string, name: string) {
  return useQuery({
    queryKey: keys.machine(team, name),
    queryFn: () => api.get<Machine>(machinePath(team, name)),
    refetchInterval: (q) => pollEvery(q.state.data?.state === "creating"),
  });
}

export function useGrants(team: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.grants(team, name),
    queryFn: () => api.get<Grant[]>(`${machinePath(team, name)}/grants`),
    enabled,
  });
}

export function useMachineAudit(team: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.audit(team, name),
    queryFn: () =>
      api.get<AuditPage>(`/api/v1/teams/${p(team)}/audit?machine=${encodeURIComponent(name)}&limit=10`),
    enabled,
  });
}

/** Mutations on one machine; each refreshes what it may have changed. */
export function useMachineActions(team: string, name: string) {
  const qc = useQueryClient();
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.machines(team) }),
      qc.invalidateQueries({ queryKey: keys.machine(team, name) }),
      qc.invalidateQueries({ queryKey: keys.audit(team, name) }),
      qc.invalidateQueries({ queryKey: ["audit-log", team] }),
    ]);
  const path = machinePath(team, name);
  const one = <V,>(fn: (v: V) => Promise<unknown>) => useMutation({ mutationFn: fn, onSettled: settle });
  return {
    start: one((_: void) => api.post<Machine>(`${path}/start`)),
    stop: one((_: void) => api.post<Machine>(`${path}/stop`)),
    resize: one((body: { vcpus?: number; mem_mib?: number; disk_gib?: number }) =>
      api.post<Machine>(`${path}/resize`, body),
    ),
    clone: one((clone: string) => api.post<Machine>(`${path}/clone`, { name: clone })),
    configure: one((idle_stop_minutes: number) => api.patch<Machine>(path, { idle_stop_minutes })),
    // The machine's own query is left alone: dropping it while its page is
    // still mounted makes the page fetch the deleted machine again (a 404).
    remove: useMutation({
      mutationFn: () => api.del(path),
      onSuccess: () => qc.invalidateQueries({ queryKey: keys.machines(team) }),
    }),
  };
}

export function useCreateMachine(team: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: unknown) => api.post<Machine>(machinesPath(team), body),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.machines(team) }),
  });
}

export function useGrantActions(team: string, name: string) {
  const qc = useQueryClient();
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.grants(team, name) }),
      qc.invalidateQueries({ queryKey: keys.audit(team, name) }),
    ]);
  const path = (email: string) => `${machinePath(team, name)}/grants/${p(email)}`;
  return {
    put: useMutation({
      mutationFn: ({ email, role }: { email: string; role: MachineRole }) => api.put(path(email), { role }),
      onSettled: settle,
    }),
    revoke: useMutation({ mutationFn: (email: string) => api.del(path(email)), onSettled: settle }),
  };
}

export function useSignOut() {
  return useMutation({ mutationFn: () => api.post("/auth/web/logout") });
}

export function useRecentAudit(team: string, enabled: boolean, limit = 8) {
  return useQuery({
    queryKey: [...keys.auditLog(team, {}), "recent", limit],
    queryFn: () => api.get<AuditPage>(auditPath(team, {}, undefined, limit)),
    enabled,
  });
}

export function useAuditLog(team: string, filter: AuditFilter) {
  return useInfiniteQuery({
    queryKey: keys.auditLog(team, filter),
    queryFn: ({ pageParam }) => api.get<AuditPage>(auditPath(team, filter, pageParam)),
    initialPageParam: undefined as number | undefined,
    getNextPageParam: (last) => last.next_before ?? undefined,
  });
}

export function useMembers(team: string) {
  return useQuery({
    queryKey: keys.members(team),
    queryFn: () => api.get<Member[]>(`/api/v1/teams/${p(team)}/members`),
  });
}

export function useMemberActions(team: string) {
  const qc = useQueryClient();
  // A role change can be your own, and removal drops grants on machines.
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.members(team) }),
      qc.invalidateQueries({ queryKey: keys.me }),
      qc.invalidateQueries({ queryKey: keys.machines(team) }),
      qc.invalidateQueries({ queryKey: ["audit-log", team] }),
    ]);
  const member = (email: string) => `/api/v1/teams/${p(team)}/members/${p(email)}`;
  return {
    add: useMutation({
      mutationFn: (m: { email: string; role: TeamRole }) => api.post(`/api/v1/teams/${p(team)}/members`, m),
      onSettled: settle,
    }),
    setRole: useMutation({
      mutationFn: ({ email, role }: { email: string; role: TeamRole }) => api.patch(member(email), { role }),
      onSettled: settle,
    }),
    remove: useMutation({ mutationFn: (email: string) => api.del(member(email)), onSettled: settle }),
  };
}

export function useSessions() {
  return useQuery({ queryKey: keys.sessions, queryFn: () => api.get<SessionInfo[]>("/api/v1/me/sessions") });
}

export function useSessionActions() {
  const qc = useQueryClient();
  const settle = () => qc.invalidateQueries({ queryKey: keys.sessions });
  return {
    revoke: useMutation({ mutationFn: (id: string) => api.del(`/api/v1/me/sessions/${p(id)}`), onSettled: settle }),
    revokeOthers: useMutation({
      mutationFn: () => api.del<{ revoked: number }>("/api/v1/me/sessions"),
      onSettled: settle,
    }),
  };
}

export function useCertificates(limit = 100) {
  return useQuery({
    queryKey: [...keys.certificates, limit],
    queryFn: () => api.get<Certificate[]>(`/api/v1/me/certificates?limit=${limit}`),
  });
}
