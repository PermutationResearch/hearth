import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, p } from "./api";
import type { Answer } from "./questions";
import type {
  AuditFilter,
  AuditPage,
  Certificate,
  DurableRef,
  DurableState,
  Grant,
  MachineAccount,
  Image,
  NewTask,
  Template,
  Inbox,
  Loop,
  Machine,
  MachineCheckpoint,
  MachineRecovery,
  MachineRole,
  MachineUsage,
  Me,
  RestorePreview,
  Member,
  NewLoop,
  NewRule,
  NotesListing,
  RulesListing,
  SkillsListing,
  SkillVersion,
  NativePermission,
  Papercut,
  ProviderInfo,
  RedactionOverview,
  RedactionProfile,
  RedactionRun,
  RedactionRunDetail,
  RedactionRunState,
  SessionInfo,
  Task,
  TaskDetail,
  TeamRole,
  Thread,
  ThreadMode,
  ToolCall,
  ThreadEvent,
  Routine,
  RoutineFields,
  Teammate,
  TeammateAsk,
  TeammateDetail,
  TeammateFields,
  Worktree,
} from "./types";

export const keys = {
  me: ["me"] as const,
  images: ["images"] as const,
  templates: (team: string) => ["templates", team] as const,
  machines: (team: string) => ["machines", team] as const,
  usage: (team: string) => ["usage", team] as const,
  machine: (team: string, name: string) => ["machine", team, name] as const,
  /** A machine's checkpoints; a prefix of each restore preview's key. */
  checkpoints: (team: string, name: string) => ["checkpoints", team, name] as const,
  restorePreview: (team: string, name: string, id: string) => ["checkpoints", team, name, "preview", id] as const,
  grants: (team: string, name: string) => ["grants", team, name] as const,
  durable: (team: string, name: string) => ["durable", team, name] as const,
  accounts: (team: string, name: string) => ["accounts", team, name] as const,
  audit: (team: string, machine: string) => ["audit", team, machine] as const,
  auditLog: (team: string, filter: AuditFilter) => ["audit-log", team, filter] as const,
  members: (team: string) => ["members", team] as const,
  sessions: ["sessions"] as const,
  certificates: ["certificates"] as const,
  threads: (team: string, machine: string) => ["threads", team, machine] as const,
  /** Every thread of a team the person may see; a prefix of each machine's. */
  teamThreads: (team: string) => ["threads", team] as const,
  models: ["models"] as const,
  providers: (team: string, machine: string) => ["providers", team, machine] as const,
  thread: (id: string) => ["thread", id] as const,
  toolCalls: (id: string) => ["tool-calls", id] as const,
  permissions: (id: string) => ["provider-permissions", id] as const,
  tasks: (team: string, machine: string, all: boolean) => ["tasks", team, machine, all] as const,
  task: (team: string, machine: string, id: number) => ["tasks", team, machine, "task", id] as const,
  teamTasks: (team: string, machine: string) => ["team-tasks", team, machine] as const,
  papercuts: (team: string, all: boolean) => ["papercuts", team, all] as const,
  worktrees: (team: string, machine: string) => ["worktrees", team, machine] as const,
  routines: (team: string, machine: string) => ["routines", team, machine] as const,
  /** A machine's loops; a prefix of each loop's key, so one refresh covers both. */
  loops: (team: string, machine: string) => ["loops", team, machine] as const,
  loop: (team: string, machine: string, id: string) => ["loops", team, machine, id] as const,
  teammates: (team: string) => ["teammates", team] as const,
  teammate: (team: string, handle: string) => ["teammate", team, handle] as const,
  /** Instance-wide; a prefix of each run's key, so one refresh covers both. */
  redaction: ["redaction"] as const,
  redactionRun: (id: string) => ["redaction", "run", id] as const,
  teamNotes: (team: string) => ["notes", team] as const,
  myNotes: ["notes", "mine"] as const,
  skills: (team: string) => ["skills", team] as const,
  rules: (team: string) => ["approval-rules", team] as const,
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

/** The team's private image templates (its members only). */
export function useTemplates(team: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.templates(team),
    queryFn: () => api.get<Template[]>(`/api/v1/teams/${p(team)}/templates`),
    enabled,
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
    queryFn: () => api.get<Machine[]>(machinesPath(team)),
    refetchInterval: (q) => pollEvery(q.state.data?.some((m) => m.state === "creating") ?? false),
  });
}

export function useProviders(team: string, machine: string) {
  return useQuery({
    queryKey: keys.providers(team, machine),
    queryFn: () => api.get<ProviderInfo[]>(`${machinePath(team, machine)}/providers`),
    enabled: !!team && !!machine,
    retry: false,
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

export function useAccounts(team: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.accounts(team, name),
    queryFn: () => api.get<MachineAccount[]>(`${machinePath(team, name)}/accounts`),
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

/** The machine's published checkpoints, newest first. Owners only. */
export function useCheckpoints(team: string, name: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.checkpoints(team, name),
    queryFn: () => api.get<MachineCheckpoint[]>(`${machinePath(team, name)}/checkpoints`),
    enabled,
  });
}

/** What restoring to checkpoint `id` would not undo; read fresh each time. */
export function useRestorePreview(team: string, name: string, id: string) {
  return useQuery({
    queryKey: keys.restorePreview(team, name, id),
    queryFn: () => api.get<RestorePreview>(`${machinePath(team, name)}/checkpoints/${p(id)}/restore-preview`),
    staleTime: 0,
  });
}

/** Restore the machine's disk to a checkpoint, keeping the replaced disk. */
export function useRestore(team: string, name: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (checkpoint: string) =>
      api.post<MachineRecovery>(`${machinePath(team, name)}/restore`, { checkpoint }),
    onSettled: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: keys.checkpoints(team, name) }),
        qc.invalidateQueries({ queryKey: keys.machine(team, name) }),
        qc.invalidateQueries({ queryKey: keys.machines(team) }),
        qc.invalidateQueries({ queryKey: keys.audit(team, name) }),
      ]),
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
    start: one((_: void) => api.post<Machine>(`${path}/start`)),
    reprovisionAccounts: one((_: void) => api.act<Machine>(`${path}/accounts/reprovision`)),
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
      qc.invalidateQueries({ queryKey: keys.accounts(team, name) }),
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
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => api.post("/auth/web/logout"),
    onSuccess: async () => {
      // Cancel before clearing: a late private response must not repopulate
      // data that history navigation or a different session could reuse.
      await qc.cancelQueries();
      qc.clear();
    },
  });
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
      qc.invalidateQueries({ queryKey: ["accounts", team] }),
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

// ---- notes (docs/plans/notes.md) -------------------------------------------

export function useTeamNotes(team: string) {
  return useQuery({
    queryKey: keys.teamNotes(team),
    queryFn: () => api.get<NotesListing>(`/api/v1/teams/${p(team)}/notes`),
  });
}

export function useMyNotes() {
  return useQuery({ queryKey: keys.myNotes, queryFn: () => api.get<NotesListing>("/api/v1/me/notes") });
}

/** Writes to one list of notes: a team's, or the caller's own when `team` is absent. */
export function useNoteActions(team?: string) {
  const qc = useQueryClient();
  const base = team === undefined ? "/api/v1/me/notes" : `/api/v1/teams/${p(team)}/notes`;
  const settle = () => qc.invalidateQueries({ queryKey: team === undefined ? keys.myNotes : keys.teamNotes(team) });
  return {
    add: useMutation({ mutationFn: (text: string) => api.post<NotesListing>(base, { text }), onSettled: settle }),
    remove: useMutation({ mutationFn: (id: number) => api.del(`${base}/${id}`), onSettled: settle }),
    /** Accept (with the text as edited, if it was) or decline a proposal. */
    decide: useMutation({
      mutationFn: ({ id, verb, text }: { id: number; verb: "accept" | "decline"; text?: string }) =>
        api.post<NotesListing>(`${base}/proposals/${id}/${verb}`, text === undefined ? {} : { text }),
      onSettled: () => Promise.all([settle(), qc.invalidateQueries({ queryKey: ["inbox"] })]),
    }),
  };
}

// ---- approval rules (docs/plans/approval-rules.md) --------------------------

export function useTeamRules(team: string) {
  return useQuery({
    queryKey: keys.rules(team),
    queryFn: () => api.get<RulesListing>(`/api/v1/teams/${p(team)}/approval-rules`),
  });
}

/** A team admin's changes to the team's rules: each applies from every
 * thread's next call. */
export function useRuleActions(team: string) {
  const qc = useQueryClient();
  const base = `/api/v1/teams/${p(team)}/approval-rules`;
  const settle = () => qc.invalidateQueries({ queryKey: keys.rules(team) });
  return {
    add: useMutation({ mutationFn: (rule: NewRule) => api.post<RulesListing>(base, rule), onSettled: settle }),
    remove: useMutation({ mutationFn: (id: number) => api.del(`${base}/${id}`), onSettled: settle }),
  };
}

// ---- skills (docs/plans/skills.md) -----------------------------------------

export function useTeamSkills(team: string) {
  return useQuery({
    queryKey: keys.skills(team),
    queryFn: () => api.get<SkillsListing>(`/api/v1/teams/${p(team)}/skills`),
  });
}

export function useSkillActions(team: string) {
  const qc = useQueryClient();
  const base = `/api/v1/teams/${p(team)}/skills`;
  const settle = () => qc.invalidateQueries({ queryKey: keys.skills(team) });
  return {
    draft: useMutation({
      mutationFn: (d: { name: string; description: string; body: string }) =>
        api.post<Pick<SkillVersion, "id" | "name" | "version" | "state">>(base, d),
      onSettled: settle,
    }),
    /** Publish (on the passing run the server finds for this version) or retire. */
    move: useMutation({
      mutationFn: ({ id, verb }: { id: string; verb: "publish" | "retire" }) =>
        api.post<SkillsListing>(`${base}/${p(id)}/${verb}`, {}),
      onSettled: settle,
    }),
  };
}

// ---- threads (the machine's agent) ----------------------------------------

const threadsPath = (team: string, machine: string) => `${machinePath(team, machine)}/threads`;
const threadPath = (id: string) => `/api/v1/threads/${p(id)}`;

export function useThreads(team: string, machine: string) {
  return useQuery({
    queryKey: keys.threads(team, machine),
    queryFn: () => api.get<Thread[]>(threadsPath(team, machine)),
    refetchInterval: (q) => pollEvery(q.state.data?.some((t) => t.state === "running") ?? false),
  });
}

/** The team's threads for the sidebar, newest first. Polled faster while
 * one works or waits, so the pills keep up. */
export function useTeamThreads(team: string | undefined) {
  return useQuery({
    queryKey: keys.teamThreads(team ?? ""),
    queryFn: () => api.get<Thread[]>(`/api/v1/teams/${p(team ?? "")}/threads`),
    enabled: !!team,
    refetchInterval: (q) =>
      q.state.data?.some((t) => t.state === "running" || t.state === "waiting_approval") ? 4000 : 15000,
  });
}

/** The models a thread may use, and the default. */
export function useModels() {
  return useQuery({
    queryKey: keys.models,
    queryFn: () => api.get<{ models: string[]; default: string }>("/api/v1/models"),
    staleTime: 5 * 60_000,
  });
}

export function useThread(id: string) {
  return useQuery({ queryKey: keys.thread(id), queryFn: () => api.get<Thread>(threadPath(id)) });
}

export function useToolCalls(id: string) {
  return useQuery({ queryKey: keys.toolCalls(id), queryFn: () => api.get<ToolCall[]>(`${threadPath(id)}/tool-calls`) });
}

export interface NewThread {
  title?: string;
  token_budget?: number;
  provider?: string;
  message: string;
  mode: ThreadMode;
  model?: string;
  workdir?: string;
  verify?: string;
}

export function useCreateThread(team: string, machine: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: NewThread) => api.post<Thread>(threadsPath(team, machine), body),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.teamThreads(team) }),
  });
}

/** Start a thread on any of the team's machines (the home composer). */
export function useStartThread(team: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ machine, ...body }: NewThread & { machine: string }) =>
      api.post<Thread>(threadsPath(team, machine), body),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.teamThreads(team) }),
  });
}

/** Steering one thread. The live journal shows what each one caused; the
 * thread's own record (state, mode, tokens) is fetched again. */
export function useThreadActions(id: string) {
  const qc = useQueryClient();
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.thread(id) }),
      qc.invalidateQueries({ queryKey: keys.toolCalls(id) }),
      qc.invalidateQueries({ queryKey: ["threads"] }),
    ]);
  const one = <V,>(fn: (v: V) => Promise<unknown>) => useMutation({ mutationFn: fn, onSettled: settle });
  return {
    send: one((text: string) => api.post(`${threadPath(id)}/messages`, { text })),
    approve: one((call: string) => api.post(`${threadPath(id)}/tool-calls/${p(call)}/approve`)),
    deny: one((call: string) => api.post(`${threadPath(id)}/tool-calls/${p(call)}/deny`)),
    answer: one(({ call, answers }: { call: string; answers: Answer[] }) =>
      api.post(`${threadPath(id)}/tool-calls/${p(call)}/answer`, { answers })),
    cancel: one((_: void) => api.post(`${threadPath(id)}/cancel`)),
    mode: one((mode: ThreadMode) => api.patch<Thread>(threadPath(id), { mode })),
  };
}

/** A native thread's recorded permission requests (C13). */
export function useNativePermissions(id: string) {
  return useQuery({
    queryKey: keys.permissions(id),
    queryFn: () => api.get<NativePermission[]>(`${threadPath(id)}/provider-permissions`),
  });
}

/** Decide one native request: its own route, never a tool-call decision. */
export function useNativePermissionDecision(id: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ permission, approve }: { permission: string; approve: boolean }) =>
      api.act(`${threadPath(id)}/provider-permissions/${p(permission)}/${approve ? "approve" : "deny"}`),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.permissions(id) }),
  });
}

/** The machine's tasks, refreshed every 15 s while shown: agents change
 * them as they work. */
export function useTasks(team: string, machine: string, all: boolean) {
  return useQuery({
    queryKey: keys.tasks(team, machine, all),
    queryFn: () => api.get<Task[]>(`${machinePath(team, machine)}/tasks${all ? "?all=true" : ""}`),
    refetchInterval: 15_000,
  });
}

/** One task with its blockers and history. */
export function useTask(team: string, machine: string, id: number | null) {
  return useQuery({
    queryKey: keys.task(team, machine, id ?? 0),
    queryFn: () => api.get<TaskDetail>(`${machinePath(team, machine)}/tasks/${id}`),
    enabled: id != null,
    refetchInterval: 15_000,
  });
}

/** Tasks across a team's machines the caller holds a role on (TS-D6):
 * open ones and those closed in the last 7 days, of one machine or all. */
export function useTeamTasks(team: string, machine: string) {
  return useQuery({
    queryKey: keys.teamTasks(team, machine),
    queryFn: () =>
      api.get<{ tasks: Task[]; truncated: boolean }>(
        `/api/v1/teams/${p(team)}/tasks${machine ? `?machine=${p(machine)}` : ""}`,
      ),
    refetchInterval: 15_000,
  });
}

/** What a person does to a team's tasks (TS-D1, TS-D2): add, close, start a
 * thread on one, and release a thread's claim, each on the task's machine. */
export function useTaskActions(team: string) {
  const qc = useQueryClient();
  const base = (machine: string) => `${machinePath(team, machine)}/tasks`;
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: ["tasks", team] }),
      qc.invalidateQueries({ queryKey: ["team-tasks", team] }),
    ]);
  return {
    add: useMutation({
      mutationFn: ({ machine, ...t }: NewTask & { machine: string }) => api.post<Task>(base(machine), t),
      onSettled: settle,
    }),
    close: useMutation({
      mutationFn: ({ machine, id, outcome, note }: TaskRef & { outcome: "done" | "dropped"; note: string }) =>
        api.post(`${base(machine)}/${id}/close`, { outcome, note }),
      onSettled: settle,
    }),
    start: useMutation({
      mutationFn: ({ machine, id, message, mode }: TaskRef & { message?: string; mode: ThreadMode }) =>
        api.post<Thread>(`${base(machine)}/${id}/start`, { ...(message ? { message } : {}), mode }),
      onSettled: settle,
    }),
    release: useMutation({
      mutationFn: ({ machine, id }: TaskRef) => api.act(`${base(machine)}/${id}/release`),
      onSettled: settle,
    }),
  };
}

/** A task by its machine and number: the routes are per machine. */
export interface TaskRef {
  machine: string;
  id: number;
}

export function usePapercuts(team: string, all: boolean) {
  return useQuery({
    queryKey: keys.papercuts(team, all),
    queryFn: () => api.get<Papercut[]>(`/api/v1/teams/${p(team)}/papercuts${all ? "?all=true" : ""}`),
  });
}

export function useResolvePapercut(team: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, note }: { id: number; note: string }) =>
      api.post(`/api/v1/teams/${p(team)}/papercuts/${id}/resolve`, { note }),
    onSettled: () => qc.invalidateQueries({ queryKey: ["papercuts", team] }),
  });
}

/** Take a fresh snapshot of the thread's changes (editors; the journal
 * carries it to every open page). */
export function useRefreshChanges(id: string) {
  return useMutation({ mutationFn: () => api.post<ThreadEvent>(`${threadPath(id)}/changes`) });
}

export function useWorktrees(team: string, machine: string) {
  return useQuery({
    queryKey: keys.worktrees(team, machine),
    queryFn: () => api.get<Worktree[]>(`${machinePath(team, machine)}/worktrees`),
  });
}

export function useRemoveWorktree(team: string, machine: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, force }: { id: number; force: boolean }) =>
      api.post(`${machinePath(team, machine)}/worktrees/${id}/remove`, { force }),
    onSettled: () => qc.invalidateQueries({ queryKey: keys.worktrees(team, machine) }),
  });
}

export function useRoutines(team: string, machine: string) {
  return useQuery({
    queryKey: keys.routines(team, machine),
    queryFn: () => api.get<Routine[]>(`${machinePath(team, machine)}/routines`),
  });
}

export function useCreateRoutine(team: string, machine: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (fields: RoutineFields) => api.post<Routine>(`${machinePath(team, machine)}/routines`, fields),
    onSuccess: () => qc.invalidateQueries({ queryKey: keys.routines(team, machine) }),
  });
}

/** Change, pause, resume, run or remove one routine. */
export function useRoutine(team: string, machine: string, id: string) {
  const qc = useQueryClient();
  const path = `/api/v1/routines/${p(id)}`;
  const settle = () => {
    qc.invalidateQueries({ queryKey: keys.routines(team, machine) });
    qc.invalidateQueries({ queryKey: keys.threads(team, machine) });
  };
  return {
    update: useMutation({
      mutationFn: (change: Partial<RoutineFields> & { enabled?: boolean }) => api.patch<Routine>(path, change),
      onSettled: settle,
    }),
    run: useMutation({ mutationFn: () => api.post<{ thread: string }>(`${path}/run`), onSettled: settle }),
    remove: useMutation({ mutationFn: () => api.del(path), onSettled: settle }),
  };
}

const loopsPath = (team: string, machine: string) => `${machinePath(team, machine)}/loops`;

/** A loop iterating, or a person's move settling, polls faster. */
const loopBusy = (l: Loop) => l.state === "running" || l.state === "stopping";

/** A machine's loops, newest first, without their iterations. */
export function useLoops(team: string, machine: string) {
  return useQuery({
    queryKey: keys.loops(team, machine),
    queryFn: () => api.get<Loop[]>(loopsPath(team, machine)),
    refetchInterval: (q) => pollEvery(q.state.data?.some(loopBusy) ?? false),
  });
}

/** One loop with its iterations, read while it is shown. */
export function useLoop(team: string, machine: string, id: string, enabled: boolean) {
  return useQuery({
    queryKey: keys.loop(team, machine, id),
    queryFn: () => api.get<Loop>(`${loopsPath(team, machine)}/${p(id)}`),
    enabled,
    refetchInterval: (q) => pollEvery(q.state.data ? loopBusy(q.state.data) : false),
  });
}

export function useCreateLoop(team: string, machine: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: NewLoop) => api.post<Loop>(loopsPath(team, machine), body),
    onSettled: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: keys.loops(team, machine) }),
        qc.invalidateQueries({ queryKey: keys.threads(team, machine) }),
      ]),
  });
}

/** Pause, resume or stop one loop. Stopping cancels its running iteration. */
export function useLoopActions(team: string, machine: string, id: string) {
  const qc = useQueryClient();
  const settle = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: keys.loops(team, machine) }),
      qc.invalidateQueries({ queryKey: keys.threads(team, machine) }),
    ]);
  const move = (verb: "pause" | "resume" | "stop") =>
    useMutation({ mutationFn: () => api.post<Loop>(`${loopsPath(team, machine)}/${p(id)}/${verb}`), onSettled: settle });
  return { pause: move("pause"), resume: move("resume"), stop: move("stop") };
}

const teammatesPath = (team: string) => `/api/v1/teams/${p(team)}/teammates`;

/** A team's teammates; a teammate working polls, so its status stays fresh. */
export function useTeammates(team: string) {
  return useQuery({
    queryKey: keys.teammates(team),
    queryFn: () => api.get<Teammate[]>(teammatesPath(team)),
    refetchInterval: (q) => (q.state.data?.some((m) => m.status !== "idle" || m.waiting > 0) ? 5000 : false),
  });
}

export function useTeammate(team: string, handle: string) {
  return useQuery({
    queryKey: keys.teammate(team, handle),
    queryFn: () => api.get<TeammateDetail>(`${teammatesPath(team)}/${p(handle)}`),
    refetchInterval: (q) => (q.state.data && (q.state.data.status !== "idle" || q.state.data.waiting > 0) ? 5000 : false),
  });
}

export function useCreateTeammate(team: string) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (fields: TeammateFields) => api.post<TeammateDetail>(teammatesPath(team), fields),
    onSuccess: () => qc.invalidateQueries({ queryKey: keys.teammates(team) }),
  });
}

/** Change, remove or hand work to one teammate. */
export function useTeammateActions(team: string, handle: string) {
  const qc = useQueryClient();
  const path = `${teammatesPath(team)}/${p(handle)}`;
  const settle = () => {
    qc.invalidateQueries({ queryKey: keys.teammates(team) });
    qc.invalidateQueries({ queryKey: keys.teammate(team, handle) });
  };
  return {
    update: useMutation({
      mutationFn: (change: Partial<Omit<TeammateFields, "handle" | "machine">>) => api.patch<TeammateDetail>(path, change),
      onSettled: settle,
    }),
    remove: useMutation({ mutationFn: () => api.del(path), onSettled: settle }),
    ask: useMutation({
      mutationFn: (ask: { message: string; title?: string }) => api.post<TeammateAsk>(`${path}/asks`, ask),
      onSettled: settle,
    }),
    cancel: useMutation({
      mutationFn: (id: number) => api.post<TeammateAsk>(`${path}/asks/${id}/cancel`),
      onSettled: settle,
    }),
  };
}

/** The person's notifications; the count stays fresh by polling. */
export function useInbox(all = false) {
  return useQuery({
    queryKey: ["inbox", all],
    queryFn: () => api.get<Inbox>(`/api/v1/me/notifications${all ? "?all=true" : ""}`),
    refetchInterval: 20_000,
  });
}

/** Mark these notifications read, or all of them. */
export function useReadNotifications() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (ids?: number[]) => api.post<{ read: number }>("/api/v1/me/notifications/read", ids ? { ids } : {}),
    onSettled: () => qc.invalidateQueries({ queryKey: ["inbox"] }),
  });
}

const durablePath = (team: string, name: string) => `${machinePath(team, name)}/durable`;

/** pi-durable references on a machine, with its thread worktrees. */
export function useDurable(team: string, name: string) {
  return useQuery({
    queryKey: keys.durable(team, name),
    queryFn: () => api.get<DurableState>(durablePath(team, name)),
  });
}

/** Check (as its owner) or forget one reference; the list refreshes after. */
export function useDurableActions(team: string, name: string) {
  const client = useQueryClient();
  const settle = () => client.invalidateQueries({ queryKey: keys.durable(team, name) });
  return {
    check: useMutation({
      mutationFn: (id: string) => api.act<DurableRef>(`${durablePath(team, name)}/${encodeURIComponent(id)}/check`),
      onSettled: settle,
    }),
    remove: useMutation({
      mutationFn: (id: string) => api.del(`${durablePath(team, name)}/${encodeURIComponent(id)}`),
      onSettled: settle,
    }),
  };
}

/** A run that still moves by itself: refresh while one does. */
const MOVING: RedactionRunState[] = ["queued", "running", "cancelling"];

/** Historical redaction's rules, profiles and runs (instance admins only). */
export function useRedaction() {
  return useQuery({
    queryKey: keys.redaction,
    queryFn: () => api.get<RedactionOverview>("/api/v1/redaction"),
    refetchInterval: (q) => (q.state.data?.runs.some((r) => MOVING.includes(r.state)) ? 3000 : false),
  });
}

export function useRedactionRun(id: string) {
  return useQuery({
    queryKey: keys.redactionRun(id),
    queryFn: () => api.get<RedactionRunDetail>(`/api/v1/redaction/runs/${p(id)}`),
    refetchInterval: (q) =>
      q.state.data && (MOVING.includes(q.state.data.state) || q.state.data.deferred > 0) ? 3000 : false,
  });
}

export function useRedactionActions() {
  const client = useQueryClient();
  const settle = () => client.invalidateQueries({ queryKey: keys.redaction });
  return {
    create: useMutation({
      mutationFn: (body: { name?: string; rules?: string[] }) =>
        api.post<RedactionProfile>("/api/v1/redaction/profiles", body),
      onSettled: settle,
    }),
    profile: useMutation({
      mutationFn: ({ id, action }: { id: string; action: "publish" | "retire" }) =>
        api.act<RedactionProfile>(`/api/v1/redaction/profiles/${p(id)}/${action}`),
      onSettled: settle,
    }),
    start: useMutation({
      mutationFn: (profile: string) => api.post<RedactionRun>("/api/v1/redaction/runs", { profile }),
      onSettled: settle,
    }),
    run: useMutation({
      mutationFn: ({ id, action }: { id: string; action: "pause" | "resume" | "cancel" }) =>
        api.act<RedactionRun>(`/api/v1/redaction/runs/${p(id)}/${action}`),
      onSettled: settle,
    }),
  };
}
