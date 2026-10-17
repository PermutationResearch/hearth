import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "./api";
import type { AuditPage, Grant, Image, Machine, MachineRole, Me } from "./types";

export const keys = {
  me: ["me"] as const,
  images: ["images"] as const,
  machines: (team: string) => ["machines", team] as const,
  machine: (team: string, name: string) => ["machine", team, name] as const,
  grants: (team: string, name: string) => ["grants", team, name] as const,
  audit: (team: string, machine: string) => ["audit", team, machine] as const,
};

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
