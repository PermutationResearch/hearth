import { ListChecks, NotebookPen, Puzzle, Scissors, ScrollText, Server, Users } from "lucide-react";
import { Suspense, lazy } from "react";
import type { RouteObject } from "react-router";
import { Shell } from "./components/Shell";
import { Audit } from "./pages/Audit";
import { AccountWallet } from "./pages/AccountWallet";
import { InboxPage } from "./pages/InboxPage";
import { MachineDetail } from "./pages/MachineDetail";
import { MachineTasks } from "./pages/MachineTasks";
import { MachineThreads } from "./pages/MachineThreads";
import { MachinesList } from "./pages/MachinesList";
import { DecidePage } from "./pages/DecidePage";
import { HeartboxReviewPage } from "./pages/HeartboxReviewPage";
import { NotFound } from "./pages/NotFound";
import { MyNotes, TeamNotes } from "./pages/Notes";
import { TeamSkills } from "./pages/Skills";
import { TeamTasks } from "./pages/TeamTasks";
import { Overview } from "./pages/Overview";
import { Chat } from "./pages/Chat";
import { Papercuts } from "./pages/Papercuts";
import { Redaction } from "./pages/Redaction";
import { Hosts } from "./pages/Hosts";
import { TeamRules } from "./pages/Rules";
import { RedactionRun } from "./pages/RedactionRun";
import { Security } from "./pages/Security";
import { SignedOut } from "./pages/SignedOut";
import { SshKeys } from "./pages/SshKeys";
import { Team } from "./pages/Team";
import { TeamsPage } from "./pages/TeamsPage";
import { WorkspaceSection } from "./pages/WorkspaceSection";
import { TeammatePage } from "./pages/TeammatePage";
import { Teammates } from "./pages/Teammates";
import { ThreadView } from "./pages/ThreadView";
import { UsagePage } from "./pages/UsagePage";
import { BenchmarksPage } from "./pages/Benchmarks";
import { isTeamAdmin } from "./roles";
import type { TeamRole } from "./types";

// The terminal emulator is large; load it only for the terminal page.
const TerminalPage = lazy(() => import("./pages/TerminalPage").then((m) => ({ default: m.TerminalPage })));

export const routes: RouteObject[] = [
  { path: "/signed-out", element: <SignedOut /> },
  {
    element: <Shell />,
    children: [
      { index: true, element: <Overview /> },
      { path: "teams", element: <TeamsPage /> },
      { path: "machines", element: <WorkspaceSection title="Machines" section="machines" description="Your persistent machines and the agents working on them." icon={Server} /> },
      { path: "tasks", element: <WorkspaceSection title="Tasks" section="tasks" description="Plan, follow and review work across your machines." icon={ListChecks} /> },
      { path: "teammates", element: <WorkspaceSection title="Teammates" section="teammates" description="Reusable agents with their own instructions and responsibilities." icon={Users} /> },
      { path: "notes", element: <WorkspaceSection title="Notes" section="notes" description="Shared knowledge for your team and its agents." icon={NotebookPen} /> },
      { path: "skills", element: <WorkspaceSection title="Skills" section="skills" description="Reusable capabilities for your agents." icon={Puzzle} /> },
      { path: "papercuts", element: <WorkspaceSection title="Papercuts" section="papercuts" description="Capture friction and turn it into better workflows." icon={Scissors} /> },
      { path: "audit", element: <WorkspaceSection title="Audit" section="audit" description="A record of actions and changes in your team." icon={ScrollText} /> },
      { path: "machines/:team", element: <MachinesList /> },
      { path: "machines/:team/:name", element: <MachineDetail /> },
      { path: "machines/:team/:name/threads", element: <MachineThreads /> },
      { path: "machines/:team/:name/tasks", element: <MachineTasks /> },
      {
        path: "machines/:team/:name/terminal",
        element: (
          <Suspense fallback={<p role="status">Loading the terminal…</p>}>
            <TerminalPage />
          </Suspense>
        ),
      },
      { path: "threads/:id", element: <ThreadView /> },
      { path: "decide/:token", element: <DecidePage /> },
      { path: "heartboxes/:session/reviews/:review", element: <HeartboxReviewPage /> },
      { path: "chat", element: <Chat /> },
      { path: "chat/:id", element: <ThreadView /> },
      { path: "usage", element: <UsagePage /> },
      { path: "benchmarks", element: <BenchmarksPage /> },
      { path: "teammates/:team", element: <Teammates /> },
      { path: "notes/:team", element: <TeamNotes /> },
      { path: "skills/:team", element: <TeamSkills /> },
      { path: "rules/:team", element: <TeamRules /> },
      { path: "tasks/:team", element: <TeamTasks /> },
      { path: "teammates/:team/:handle", element: <TeammatePage /> },
      { path: "papercuts/:team", element: <Papercuts /> },
      { path: "teams/:team", element: <Team /> },
      { path: "audit/:team", element: <Audit /> },
      { path: "inbox", element: <InboxPage /> },
      { path: "redaction", element: <Redaction /> },
      { path: "hosts", element: <Hosts /> },
      { path: "redaction/runs/:id", element: <RedactionRun /> },
      { path: "account/wallet", element: <AccountWallet /> },
      { path: "account/security", element: <Security /> },
      { path: "account/ssh-keys", element: <SshKeys /> },
      { path: "account/notes", element: <MyNotes /> },
      { path: "*", element: <NotFound /> },
    ],
  },
];

export interface NavContext {
  /** The team being looked at, if any. */
  team?: string;
  /** The person's role in it. */
  teamRole?: TeamRole;
  /** Whether the person administers this control plane. */
  instanceAdmin?: boolean;
}

/** Product sections stay discoverable before team setup. Teamless routes
 * explain prerequisites; privileged sections still follow account roles. */
export const nav: { label: string; to: (team: string) => string; section?: string; show: (c: NavContext) => boolean }[] = [
  { label: "Overview", to: () => "/", show: () => true },
  { label: "Usage", to: (team) => `/usage${team ? `?team=${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Benchmarks", to: (team) => `/benchmarks${team ? `?team=${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Machines", section: "Build", to: (team) => `/machines${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Tasks", to: (team) => `/tasks${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Teammates", to: (team) => `/teammates${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Notes", section: "Knowledge", to: (team) => `/notes${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Skills", to: (team) => `/skills${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Rules", to: (team) => team ? `/rules/${encodeURIComponent(team)}` : "/teams", show: (c) => !!c.team },
  { label: "Teams", to: () => "/teams", section: "Manage", show: () => true },
  { label: "Papercuts", to: (team) => `/papercuts${team ? `/${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Audit", to: (team) => `/audit${team ? `/${encodeURIComponent(team)}` : ""}`, show: (c) => c.team ? isTeamAdmin(c.teamRole) : !!c.instanceAdmin },
  { label: "Redaction", to: () => "/redaction", show: (c) => !!c.instanceAdmin },
  { label: "Hosts", to: () => "/hosts", show: (c) => !!c.instanceAdmin },
];

/** The account pages. Browser extension, field notes and HLDD wait for their data. */
export const accountNav: { label: string; to: string }[] = [
  { label: "Wallet", to: "/account/wallet" },
  { label: "Security", to: "/account/security" },
  { label: "SSH keys", to: "/account/ssh-keys" },
  { label: "Your notes", to: "/account/notes" },
];

const TEAM_SECTIONS = ["machines", "tasks", "teams", "audit", "papercuts", "teammates", "notes", "skills", "rules"];

/** Where the team switcher goes: the same section for the other team (a
 * machine's page becomes that team's machine list); from a thread, the
 * other team's home; elsewhere (home, the inbox, the account pages) it
 * stays, and only the sidebar changes. */
export function teamSwitchTarget(pathname: string, team: string): string {
  const section = pathname.split("/")[1] ?? "";
  if (TEAM_SECTIONS.includes(section)) return `/${section}/${encodeURIComponent(team)}`;
  if (section === "threads") return "/";
  return pathname;
}

/** The team a path is about, if it is a team page. */
export function teamInPath(pathname: string): string | undefined {
  const [, section, team] = pathname.split("/");
  return TEAM_SECTIONS.includes(section ?? "") && team ? decodeURIComponent(team) : undefined;
}
