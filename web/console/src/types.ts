import type {ReviewTaskLink} from "./workbench";

export type TeamRole = "member" | "admin" | "owner";
export type MachineRole = "viewer" | "editor" | "owner";
export type MachineState = "creating" | "running" | "stopped";

export interface Me {
  user: { id: string; email: string | null; display_name: string | null; instance_admin: boolean; issuer: string };
  teams: { slug: string; name: string; role: TeamRole }[];
  /** Your account name on every machine. */
  login: string | null;
}

export interface Machine {
  id: string;
  team_id: string;
  name: string;
  host_id: string;
  host_machine_name: string;
  image: string;
  vcpus: number;
  mem_mib: number;
  disk_gib: number | null;
  state: MachineState;
  /** How it last stopped: `clean`, `forced` or `crashed`. */
  last_stop: string | null;
  guest_ip: string | null;
  guest_host_key: string | null;
  idle_stop_minutes: number;
  cloned_from: string | null;
  /** The machine this is a trial copy of (`try_in_clone`), deleted when its
   * call ends; null for every ordinary machine. Older servers omit it. */
  trial_of?: string | null;
  /** The caller's own grant. Being a team admin or owner is no role here. */
  my_role: MachineRole | null;
  /** Whether the caller may grant roles on it: its owner, or a team admin. */
  can_share: boolean;
}

/** Machine data returned by mutations, before caller-specific roles are attached. */
export type MachineRecord = Omit<Machine, "my_role" | "can_share">;

export interface Image {
  name: string;
  os: string;
  size_gib: number;
  host: string;
}

/** One curated note (docs/plans/notes.md): a short entry every new thread starts with. */
export interface Note {
  id: number;
  text: string;
  created_at_unix: number;
  /** Who added it; null for the control plane's local admin. */
  created_by: string | null;
  /** A team note's eval gate (docs/plans/notes.md, phase 3): a passing `hold`
   * run, or none because the team kept no eval suite; null for person notes. */
  evaluated: "verdict" | "unevaluated" | null;
  eval_run: string | null;
}

/** A change an agent proposed with the `note` tool, waiting for a person. */
export interface NoteProposal {
  id: number;
  op: "add" | "replace" | "remove";
  /** The entry it would add (add, replace). */
  text: string | null;
  /** The entry it is about (replace, remove); `active` is false once removed. */
  target: { id: number; text: string | null; active: boolean | null } | null;
  /** The thread that proposed it. */
  thread: { id: string; title: string };
  seq: number;
  proposed_at_unix: number;
}

/** A team's notes, or one person's, with the characters they use of the cap
 * and the proposals the caller may decide. */
export interface NotesListing {
  kind: "team" | "person";
  cap: number;
  used: number;
  notes: Note[];
  proposals: NoteProposal[];
}

/** What a team's approval rule does to a call it matches
 * (docs/plans/approval-rules.md): refuse it in every mode, hold it even in
 * auto, or let it run without waiting in ask. */
export type RuleDecision = "deny" | "ask" | "allow";

/** A rule as a call's events name it: the one that held or refused it. */
export interface HeldRule {
  id: number;
  decision: RuleDecision;
  tool: string;
  /** The words a `bash` command begins with; null covers every call of the tool. */
  command: string[] | null;
  reason: string;
}

/** One of a team's active approval rules, as listed. */
export interface ApprovalRule extends HeldRule {
  summary: string;
  created_at_unix: number;
  /** Who added it; null for the control plane's local admin. */
  created_by: string | null;
}

/** A team's approval rules, and how many of the cap they use. */
export interface RulesListing {
  cap: number;
  used: number;
  rules: ApprovalRule[];
}

/** A rule as a team admin adds it. */
export interface NewRule {
  decision: RuleDecision;
  tool: string;
  command?: string[];
  reason: string;
}

/** One version of a team skill (docs/plans/skills.md). */
export interface SkillVersion {
  id: string;
  name: string;
  version: number;
  description: string;
  body: string;
  state: "draft" | "published" | "retired";
  created_at_unix: number;
  created_by: string | null;
  /** The passing `improve` run it was published on. */
  eval_run: string | null;
  published_at_unix: number | null;
  published_by: string | null;
  retired_at_unix: number | null;
}

/** A team's skills, newest version first within each name, and how much of
 * the index new threads are given they fill. */
export interface SkillsListing {
  skills: SkillVersion[];
  index_cap: number;
  index_used: number;
  /** Published skills left out of the index because it is full. */
  index_omitted: number;
  /** Whether the caller may publish and retire (team admins and owners). */
  can_manage: boolean;
}

/** A team's private image template: a host-built image only its members use. */
export interface Template {
  id: string;
  team: string;
  name: string;
  os: string;
  size_gib: number;
  system: string;
  manifest_sha256: string;
  /** The hosts it is ready on; empty when no host holds its build now. */
  hosts: { host: string; image: string; recorded_at: string }[];
}

/** One person's unprivileged account on a machine. */
export interface MachineAccount {
  email: string | null;
  display_name: string | null;
  login: string | null;
  uid: number | null;
  status: "active" | "next_start" | "locks_at_next_start" | "locked" | "reprovision_required";
}

export interface Grant {
  email: string;
  display_name: string | null;
  role: MachineRole;
  added_at_unix: number;
}

export interface AuditRow {
  id: number;
  at_unix: number;
  actor_kind: string;
  actor_email: string | null;
  action: string;
  machine: string | null;
  outcome: "ok" | "denied" | "failed";
  detail: unknown;
}

export interface AuditPage {
  rows: AuditRow[];
  next_before?: number | null;
}

export interface Member {
  email: string;
  display_name: string | null;
  role: TeamRole;
  added_at_unix: number;
}

export interface AuditFilter {
  machine?: string;
  actor?: string;
  outcome?: "" | AuditRow["outcome"];
}

export interface SessionInfo {
  id: string;
  kind: "cli" | "web";
  created_at_unix: number;
  expires_at_unix: number;
  user_agent: string | null;
  /** The session this page is using. */
  current: boolean;
}

export interface Certificate {
  /** A 63-bit number, so it travels as a string. */
  serial: string;
  principal: string;
  key_fingerprint: string;
  valid_after_unix: number;
  valid_before_unix: number;
  issued_at_unix: number;
  team: string | null;
  machine: string | null;
}

export type ThreadState =
  | "idle"
  | "running"
  | "waiting_approval"
  | "waiting_budget"
  | "paused_access"
  | "failed"
  | "stopped";
export type ThreadMode = "auto" | "ask";

export interface ProviderInfo {
  id: string;
  display_name: string;
  availability: { state: "available" | "disabled" | "unavailable"; reason?: string };
}

export interface Thread {
  id: string;
  team_id: string;
  machine_id: string;
  started_by: string;
  title: string;
  model: string;
  /** Absent in legacy responses; Hearth uses builtin in that case. */
  provider?: string;
  provider_binding?: { snapshot: Record<string, unknown>; digest: string };
  mode: ThreadMode;
  state: ThreadState;
  token_budget: number | null;
  tokens_used: number;
  created_at_unix: number;
  updated_at_unix: number;
  workdir: string;
  requires_workspace_migration: boolean;
  requires_verify_review: boolean;
  verify: string | null;
  last_seq: number;
  team: string;
  /** Null once the machine is deleted; the thread outlives it. */
  machine: string | null;
  /** The thread that started this one as a subagent. */
  parent_thread_id: string | null;
  depth: number;
  /** The routine whose firing started it. */
  routine_id: string | null;
  routine_name: string | null;
  /** The teammate whose work it is, and what it was told as it started. */
  teammate_id: string | null;
  teammate_handle: string | null;
  preamble: string | null;
  /** What it was configured with as it started: the tools it is offered. */
  configuration?: { tools?: string[] } | null;
}

/** One entry of a thread's journal. */
export interface ThreadEvent {
  seq: number;
  at_unix: number;
  actor_kind: "user" | "agent" | "system";
  actor_user: string | null;
  kind: string;
  payload: Record<string, unknown>;
}

export interface ToolCall {
  call_id: string;
  tool: string;
  arguments: unknown;
  class: "inside" | "outside";
  state:
    | "proposed"
    | "pending_approval"
    | "approved"
    | "denied"
    | "running"
    | "done"
    | "failed"
    | "uncertain"
    | "cancelled";
  decided_by: string | null;
  created_at_unix: number;
}

/** Where a task stands, as the server computes it (docs/plans/tasks-surface.md). */
export type TaskState = "ready" | "claimed" | "stale" | "blocked" | "done" | "dropped";

export interface Task {
  fleet?: { run: string; coordinator: string; state: string; attempt: string | null } | null;
  id: number;
  machine_id: string;
  /** The machine's name, in a team's list (TS-D6). */
  machine?: string | null;
  title: string;
  detail: string;
  parent: number | null;
  status: "open" | "done" | "dropped";
  state: TaskState;
  ready: boolean;
  claimed_by: string | null;
  claim_stale: boolean;
  open_blockers: number[];
  /** Open tasks waiting on this one, directly or through others. */
  unblocks: number;
  note: string | null;
  created_at_unix: number;
  closed_at_unix: number | null;
}

export interface TaskEvent {
  kind: "created" | "claimed" | "released" | "closed" | "evidence_linked";
  at_unix: number;
  thread: string | null;
  user: string | null;
  /** The person's name, when a person acted. */
  user_name: string | null;
  detail: Record<string, unknown>;
}

/** Records supplied by the authorized task-evidence reader. */
export interface TaskEvidenceItem {
  id: string;
  title: string;
  excerpt: string;
  status: "asserted" | "verified";
  source: { kind: "thread"; threadId: string; level: number; idx: number; eventSeq: number } | { kind: "team_note"; team: string; noteId: number } | { kind: "personal_note"; noteId: number };
}

export interface TaskDetail extends Task {
  evidence?: TaskEvidenceItem[];
  /** Recent links are observations, never task completion or verification state. */
  review_feedback?: ReviewTaskLink[];
  blocked_by: { id: number; status: Task["status"] }[];
  events: TaskEvent[];
}

export interface NewTask {
  title: string;
  detail?: string;
  blocked_by?: number[];
  parent?: number | null;
}

export interface Papercut {
  id: number;
  kind: string;
  category: string;
  summary: string;
  occurrences: number;
  reopened: number;
  first_seen_unix: number;
  last_seen_unix: number;
  resolved_at_unix: number | null;
  resolved_by: string | null;
  resolution_note: string | null;
  last_detail: string | null;
  last_thread: string | null;
}

/** What a thread changed in its repository, as one journal snapshot holds it. */
export interface ChangesSnapshot {
  repo: boolean;
  error?: string;
  top?: string | null;
  branch?: string | null;
  head?: string | null;
  /** Where the diff starts: a subagent worktree's starting commit, or the upstream. */
  base?: string | null;
  commits?: { sha: string; subject: string }[];
  commits_truncated?: boolean;
  /** `git status --porcelain` lines. */
  status?: string[];
  status_truncated?: boolean;
  diff?: string;
  truncated?: boolean;
}

export interface Worktree {
  id: number;
  thread: string;
  thread_title: string;
  thread_state: ThreadState;
  repo: string;
  path: string;
  branch: string;
  base: string;
  created_at_unix: number;
  /** From the thread's latest snapshot; null when none was taken. */
  uncommitted: number | null;
  commits: number | null;
  status_truncated?: boolean | null;
  commits_truncated?: boolean | null;
  checked_at_unix: number | null;
  /** The branch its parent was on, where this work lands. Null if unknown. */
  target_ref?: string | null;
  /** The root thread's own check, offered for the person to confirm. */
  root_check?: string | null;
  /** The latest try to land it. */
  landing?: { state: "reserved" | "publishing" | "published" | "refused" | "lapsed"; commit: string | null; reason: string | null } | null;
}

export type FiringOutcome =
  | "started"
  | "skipped_busy"
  | "skipped_access"
  /** The wake check found nothing new: no thread, no model call. */
  | "skipped_quiet"
  /** The person's or the team's monthly budget is spent. */
  | "skipped_budget"
  | "failed"
  | "uncertain";

/** What a routine reads before a scheduled firing (docs/plans/routine-wake-check.md). */
export type WakeCheck = "ready_tasks" | "machine_activity";

/** One firing of a routine: the thread it started, or why it did not. */
export interface RoutineFiring {
  id: number;
  /** Null while its thread is being started. */
  outcome: FiringOutcome | null;
  due_at_unix: number;
  fired_at_unix: number;
  /** Who pressed "Run now"; null for a scheduled firing. */
  manual_by: string | null;
  detail: string | null;
  /** The machine event a `machine_activity` check read up to. */
  wake_seen: number | null;
  thread: { id: string; title: string; state: ThreadState } | null;
}

/** A scheduled prompt: a thread's definition plus a schedule. */
export interface Routine {
  provider?: string;
  requires_verify_review: boolean;
  id: string;
  name: string;
  /** Five-field cron or @daily and the like, in `time_zone`. */
  schedule: string;
  time_zone: string;
  message: string;
  model: string | null;
  mode: ThreadMode;
  workdir: string;
  verify: string | null;
  token_budget: number;
  runs_as: string;
  runs_as_email: string | null;
  enabled: boolean;
  /** Why Hearth paused it; null when a person did, or it runs. */
  paused_reason: string | null;
  next_due_at_unix: number | null;
  created_at_unix: number;
  updated_at_unix: number;
  /** The teammate whose work its firings are. */
  teammate: string | null;
  /** Read before each scheduled firing; none means every firing starts a thread. */
  wake_check: WakeCheck | null;
  last: RoutineFiring | null;
  /** The newest firings while they are quiet skips: how many, since when. */
  quiet: { count: number; since_unix: number } | null;
  /** The last firing that started a thread. */
  last_started: RoutineFiring | null;
}

export interface RoutineFields {
  provider?: string;
  name: string;
  schedule: string;
  time_zone: string;
  message: string;
  mode: ThreadMode;
  workdir: string;
  verify: string;
  token_budget: number;
  /** A teammate's handle; empty for none. */
  teammate?: string;
  /** Empty for none. */
  wake_check?: WakeCheck | "";
}

/** A loop (docs/plans/loops.md): `running`, `paused` and `stopping` are
 * open; the rest are how it ended. */
export type LoopState =
  | "running"
  | "paused"
  | "stopping"
  | "passed"
  | "exhausted"
  | "stalled"
  | "stopped"
  | "failed";

/** One recorded iteration: its thread, how that thread ended, and what the
 * exit check said afterwards. */
export interface LoopIteration {
  number: number;
  thread: string;
  /** The thread's state when the check ran. */
  outcome: ThreadState;
  /** The check's exit status; null when it did not finish. */
  exit_status: number | null;
  /** The end of the check's output, at most 2,000 characters. */
  output: string;
  tokens: number;
  digest: string;
  started_at_unix: number;
  ended_at_unix: number;
}

export interface Loop {
  id: string;
  workdir: string;
  prompt: string;
  exit: string;
  verify: string | null;
  max_iterations: number;
  token_budget: number;
  tokens_used: number;
  no_progress_after: number;
  carry_exit_output: boolean;
  mode: ThreadMode;
  model: string | null;
  state: LoopState;
  /** Why it paused or ended, in words. */
  reason: string | null;
  created_at_unix: number;
  ended_at_unix: number | null;
  started_by: string | null;
  /** Only this person resumes it: its iterations act as them. */
  started_by_id: string;
  /** The newest iteration's thread, recorded or not. */
  current: { thread: string; number: number; state: ThreadState } | null;
  /** Only when one loop is read. */
  iterations?: LoopIteration[];
}

export interface NewLoop {
  prompt: string;
  exit: string;
  verify?: string;
  max_iterations: number;
  token_budget: number;
  no_progress_after?: number;
  carry_exit_output?: boolean;
  mode?: ThreadMode;
  workdir?: string;
}

/** What a teammate is doing: nothing, a thread, or waiting on a person. */
export type TeammateStatus = "idle" | "working" | "waiting";

export interface Teammate {
  id: string;
  handle: string;
  name: string;
  /** Its home machine; null once that machine is deleted. */
  machine: string | null;
  brief: string;
  status: TeammateStatus;
  current: { id: string; title: string; state: ThreadState } | null;
  /** Asks waiting in its inbox. */
  waiting: number;
}

export type AskState = "queued" | "starting" | "started" | "cancelled" | "failed" | "uncertain";

export interface TeammateAsk {
  id: number;
  message: string;
  title: string | null;
  state: AskState;
  detail: string | null;
  asked_by: string | null;
  created_at_unix: number;
  started_at_unix: number | null;
  thread: { id: string; title: string; state: ThreadState } | null;
}

export interface TeammateDetail extends Teammate {
  provider?: string;
  requires_verify_review: boolean;
  model: string | null;
  mode: ThreadMode;
  workdir: string;
  verify: string | null;
  token_budget: number;
  created_by: string | null;
  created_at_unix: number;
  updated_at_unix: number;
  asks: TeammateAsk[];
  work: { id: string; title: string; state: ThreadState; created_at_unix: number; for: string | null; routine: string | null }[];
}

export interface TeammateFields {
  provider?: string;
  handle: string;
  name: string;
  machine: string;
  brief: string;
  mode: ThreadMode;
  workdir: string;
  verify: string;
  token_budget: number;
}

export type NotificationKind =
  | "approval"
  | "budget"
  | "failed"
  | "access"
  | "done"
  | "ask_failed"
  | "routine_paused"
  | "team_note_proposal"
  | "person_note_proposal";

/** Something that needs or concerns the signed-in person. */
export interface HearthNotification {
  id: number;
  kind: NotificationKind;
  title: string;
  body: string;
  thread: string | null;
  /** A teammate's handle. */
  teammate: string | null;
  routine: string | null;
  team: string | null;
  /** The machine a routine lives on. */
  routine_machine: string | null;
  created_at_unix: number;
  read_at_unix: number | null;
}

export interface Inbox {
  unread: number;
  items: HearthNotification[];
}

/** A native provider's permission request as Hearth recorded it, with the
 * person's decision and whether delivery to the provider was intended. Never
 * a statement that the provider applied it. */
export interface NativePermission {
  permission_id: string;
  session: string;
  run: string;
  epoch: number;
  request: {
    request_id: string | number;
    call_id: string;
    title: string;
    tool_kind: string;
    tool_input: unknown;
    options: { option_id: string; name: string; kind: string }[];
    deadline_unix: number;
  };
  decision: "allow" | "deny" | null;
  option_id: string | null;
  decided_by: string | null;
  delivery_intended: boolean;
  invalidated_reason: string | null;
  actionable: boolean;
}

/** A pi-durable reference: where durable state lives on a machine; never its contents. */
export interface DurableRef {
  id: string;
  kind: "file" | "directory" | "agent_data" | "artifact";
  path: string;
  label: string | null;
  owner: string;
  thread: string | null;
  /** What the owner's login saw at the last check. */
  observed: "file" | "directory" | "other" | "missing" | null;
  size_bytes: number | null;
  sha256: string | null;
  checked_at_unix: number | null;
  created_at_unix: number;
}

export interface DurableWorktree {
  kind: "worktree";
  worktree: number;
  path: string;
  repo: string;
  branch: string;
  thread: string;
  owner: string;
  created_at_unix: number;
}

export interface DurableState {
  references: DurableRef[];
  worktrees: DurableWorktree[];
}

/** Historical redaction (docs/plans/historical-redaction.md): instance admins only. */
export interface RedactionRule {
  id: string;
  source: "gitleaks" | "hearth";
  description: string;
  /** Why it cannot apply to stored text; such a rule is never enabled. */
  unsupported: string | null;
  /** Named by the default profile. */
  default: boolean;
}

export type RedactionProfileStatus = "draft" | "published" | "retired";

export interface RedactionProfile {
  id: string;
  name: string;
  status: RedactionProfileStatus;
  revision: string;
  rules: string[];
  created_at_unix: number;
  published_at_unix: number | null;
  retired_at_unix: number | null;
}

/** What a scan did: counts per table and rule, never text. */
export interface RedactionCounts {
  tables: Record<string, { scanned: number; skipped: number; redacted: number }>;
  findings: Record<string, number>;
  receipts: number;
  cut: number;
  memory_unmatched: number;
  memory_only: Record<string, number>;
  summaries_redigested: number;
  stale: number;
  deferred: number;
  refused: Record<string, number>;
  fenced: boolean;
}

export type RedactionRunState =
  | "queued"
  | "running"
  | "paused"
  | "cancelling"
  | "cancelled"
  | "completed"
  | "failed";

export interface RedactionRun {
  id: string;
  profile_id: string;
  profile_name: string;
  state: RedactionRunState;
  /** 1: everything stored by the run's start; 2: the catch-up. */
  pass: 1 | 2;
  generation: number;
  counts: RedactionCounts;
  error: string | null;
  requested_by: string | null;
  created_at_unix: number;
  started_at_unix: number | null;
  finished_at_unix: number | null;
  /** Where the WAL stood when the run finished. */
  finished_lsn: string | null;
  shards: { total: number; queued: number; running: number; completed: number; failed: number; cancelled: number; uncertain?: number };
  /** Threads still left for later. */
  deferred: number;
}

export interface RedactionShard {
  pass: 1 | 2;
  idx: number;
  kind: "threads" | "store";
  table_name: string | null;
  state: "queued" | "running" | "completed" | "failed" | "cancelled" | "uncertain";
  failures: number;
  error: string | null;
  counts: RedactionCounts;
}

export interface RedactionRunDetail extends RedactionRun {
  shard_list: RedactionShard[];
  deferred_threads: { thread_id: string; deferred_at_unix: number; swept_at_unix: number | null; state?: "pending" | "running" | "completed" | "uncertain" }[];
}

export interface RedactionOverview {
  /** The rule set new profiles are made from. */
  revision: string;
  rules: RedactionRule[];
  profiles: RedactionProfile[];
  runs: RedactionRun[];
}

/** What a machine uses now, measured on its host (live usage). Figures are
 * absent when there is no recent sample: never stale ones. */
export interface MachineUsage {
  machine: string;
  name: string;
  sampled_at_unix: number | null;
  stale: boolean;
  running: boolean;
  /** CPU over the last interval, % of the machine's vCPUs (Firecracker's own work included). */
  cpu_percent: number | null;
  /** The last readings, oldest first, for a sparkline. */
  cpu_recent: number[];
  /** Memory the machine holds on its host: guest pages once touched stay held. */
  memory_bytes: number | null;
  memory_allocated_bytes: number;
  /** Bytes written to its volume; deleted files count until the guest discards them. */
  disk_bytes: number | null;
  disk_provisioned_bytes: number | null;
  /** Its host's build against this control plane's. */
  host_build: "same" | "different" | "unknown";
}

/** One host as instance admins see it (`GET /api/v1/hosts`): what it was
 * given and what its machines hold and use, its pool's free space and its
 * build. Figures from machine samples are null when none is recent. */
export interface HostOverview {
  name: string;
  schedulable: boolean;
  vcpus: number | null;
  mem_mib: number | null;
  disk_gib: number | null;
  capacity_source: string | null;
  machines: number;
  running: number;
  vcpus_allocated: number;
  mem_mib_allocated: number;
  disk_gib_allocated: number;
  /** Its running machines' CPU together, % of its vCPUs. */
  cpu_percent: number | null;
  /** The same at each of its last usage reports, oldest first. */
  cpu_recent: number[];
  /** Memory its running machines hold. */
  memory_bytes: number | null;
  pool_available_bytes: number | null;
  pool_sampled_at_unix: number | null;
  /** The pool figure is too old to trust, or there is none. */
  pool_stale: boolean;
  sampled_at_unix: number | null;
  build: string | null;
  host_build: MachineUsage["host_build"];
}

/** A checkpoint the journal published for a machine, newest first
 * (`GET …/machines/{machine}/checkpoints`). */
/** A guest port opened to the machine's viewers by `expose_port`, while it is
 * open (`GET .../machines/{machine}/previews`). */
export type MachinePreview = {
  id: string;
  port: number;
  /** Absent when this Hearth no longer serves previews. */
  url: string | null;
  thread_id: string;
  started_by: string;
  created_at_unix: number;
  expires_at_unix: number;
};

/** A guest port published to the internet by `publish_port`
 * (`GET .../machines/{machine}/routes`). */
export type HostingRoute = {
  id: string;
  name: string;
  port: number;
  /** Absent when this Hearth no longer serves published apps. */
  url: string | null;
  visibility: "public" | "link";
  thread_id: string | null;
  owner: string;
  created_at_unix: number;
  expires_at_unix: number | null;
};

/** One request or DNS lookup a machine made through its host's proxy
 * (`GET .../machines/{machine}/egress`). */
export type OutboundRequest = {
  at_unix: number;
  kind: "request" | "dns";
  /** `CONNECT` or an HTTP method; for a lookup, its transport. */
  method: string;
  /** The host name asked for or looked up. */
  host: string;
  port: number;
  status: number;
  bytes_up: number;
  bytes_down: number;
  ms: number;
  /** Why it was refused; absent when it went through. */
  denied: string | null;
};

/** A machine's outbound list, and where refused names stand on its host. */
export type MachineOutbound = {
  requests: OutboundRequest[];
  /** `pending`, `allowed` or `refused`, by name; a name never asked about is absent. */
  allow_states: Record<string, "pending" | "allowed" | "refused">;
};

/** What an instance admin sees (`GET /api/v1/egress/allow-requests`). */
export type EgressAllowOverview = {
  pending: {
    id: string;
    name: string;
    host: string;
    team: string;
    /** Absent once the machine is gone. */
    machine: string | null;
    requested_by: string | null;
    requested_at_unix: number;
  }[];
  allowed: {
    host_id: string;
    host: string;
    name: string;
    approved_by: string | null;
    approved_at_unix: number;
  }[];
};

/** A decision or removal; `applied` is false until the host has the new list,
 * which is sent again every minute. */
export type EgressAllowOutcome = { state: string; applied: boolean };

export type MachineCheckpoint = {
  id: string;
  thread: string;
  thread_title: string;
  /** A turn's (`builtin` or `native`), or the disk a restore replaced. */
  kind: "builtin" | "native" | "pre_restore";
  /** The person's last message before it, cut short. */
  message: string | null;
  at: number;
  consistency: "stopped" | "crash";
  standing: "live" | "retired" | "discarded";
  /** The restore that took it, for a `pre_restore` checkpoint. */
  restore: string | null;
};

/** A call after a checkpoint that a restore of the machine's disk does not
 * undo: it may have reached outside the machine. */
export type OutsideEffect = {
  thread: string;
  call_id: string;
  tool: string;
  at: number;
  state: string | null;
  /** Its arguments as journaled (and redacted then), cut short. */
  summary: string;
};

export type RestorePreview = {
  checkpoint: string;
  thread: string;
  outside_effects: OutsideEffect[];
  /** Total effects, including entries omitted from the bounded list. */
  outside_effects_total?: number;
  /** Calls after it that only touched the machine's files: undone. */
  undone_calls: number;
};

/** `POST …/machines/{machine}/restore`. */
export type MachineRecovery = {
  stop_outcome: "clean" | "forced" | "already_stopped";
  restored: {
    checkpoint: string;
    /** The replaced disk, published as a checkpoint: restoring it undoes this. */
    before: string;
    restore: string;
    kept: string;
    outside_effects: OutsideEffect[];
    /** Total effects, including entries omitted from the bounded list. */
    outside_effects_total?: number;
    undone_calls: number;
  } | null;
};
