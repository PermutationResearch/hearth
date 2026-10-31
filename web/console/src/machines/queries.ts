import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "../api";
import { machineListResponse, machineResponse } from "./response";
import { machinePath, machinesPath, pollEvery } from "../queryPaths";
import { keys } from "../queryKeys";
import type { HostOverview, MachineRecord, MachineUsage } from "../types";

/** Every host, for instance admins, refreshed as hosts are sampled. */
export function useHosts(enabled: boolean) {
  return useQuery({
    queryKey: keys.hosts,
    queryFn: () => api.get<HostOverview[]>("/api/v1/hosts"),
    enabled,
    retry: false,
    refetchInterval: 15_000,
  });
}

/** What each machine of the team uses now, refreshed as hosts are sampled
 * (every 15 s by default). A failure leaves the page on allocations. */
export function useMachineUsage(team: string) {
  return useQuery({
    queryKey: keys.usage(team),
    queryFn: () => api.get<MachineUsage[]>(`/api/v1/teams/${p(team)}/usage`),
    enabled: !!team,
    retry: false,
    refetchInterval: 15_000,
  });
}

export function useMachines(team: string) {
  return useQuery({
    queryKey: keys.machines(team),
    queryFn: async () => {
      const path = machinesPath(team);
      return machineListResponse(await api.get<unknown>(path), path);
    },
    refetchInterval: (q) => pollEvery(q.state.data?.some((m) => m.state === "creating") ?? false),
  });
}

export function useMachine(team: string, name: string) {
  return useQuery({
    queryKey: keys.machine(team, name),
    queryFn: async () => {
      const path = machinePath(team, name);
      return machineResponse(await api.get<unknown>(path), path);
    },
    refetchInterval: (q) => pollEvery(q.state.data?.state === "creating"),
  });
}

/** Mutations on one machine; each refreshes what it may have changed. */
export function useMachineActions(team: string, name: string) {
  const qc = useQueryClient();
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.machines(team) }),
      qc.invalidateQueries({ queryKey: keys.machine(team, name) }),
      qc.invalidateQueries({ queryKey: keys.accounts(team, name) }),
      qc.invalidateQueries({ queryKey: keys.audit(team, name) }),
      qc.invalidateQueries({ queryKey: ["audit-log", team] }),
    ]);
  const path = machinePath(team, name);
  const one = <V,>(fn: (v: V) => Promise<unknown>) => useMutation({ mutationFn: fn, onSettled: settle });
  return {
    start: one((_: void) => api.post<MachineRecord>(`${path}/start`)),
    reprovisionAccounts: one((_: void) => api.act<MachineRecord>(`${path}/accounts/reprovision`)),
    stop: one((_: void) => api.post<MachineRecord>(`${path}/stop`)),
    resize: one((body: { vcpus?: number; mem_mib?: number; disk_gib?: number }) =>
      api.post<MachineRecord>(`${path}/resize`, body),
    ),
    clone: one((clone: string) => api.post<MachineRecord>(`${path}/clone`, { name: clone })),
    configure: one((idle_stop_minutes: number) => api.patch<MachineRecord>(path, { idle_stop_minutes })),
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
    mutationFn: (body: unknown) => api.post<MachineRecord>(machinesPath(team), body),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.machines(team) }),
  });
}
