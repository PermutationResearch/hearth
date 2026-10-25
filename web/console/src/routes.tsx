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
import { NotFound } from "./pages/NotFound";
import { MyNotes, TeamNotes } from "./pages/Notes";
import { TeamSkills } from "./pages/Skills";
import { TeamTasks } from "./pages/TeamTasks";
import { Overview } from "./pages/Overview";
import { Chat } from "./pages/Chat";
import { Papercuts } from "./pages/Papercuts";
import { Redaction } from "./pages/Redaction";
import { RedactionRun } from "./pages/RedactionRun";
import { Security } from "./pages/Security";
import { SignedOut } from "./pages/SignedOut";
import { SshKeys } from "./pages/SshKeys";
import { Team } from "./pages/Team";
import { TeammatePage } from "./pages/TeammatePage";
import { Teammates } from "./pages/Teammates";
import { ThreadView } from "./pages/ThreadView";
import { UsagePage } from "./pages/UsagePage";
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
      { path: "chat", element: <Chat /> },
      { path: "chat/:id", element: <ThreadView /> },
      { path: "usage", element: <UsagePage /> },
      { path: "teammates/:team", element: <Teammates /> },
      { path: "notes/:team", element: <TeamNotes /> },
      { path: "skills/:team", element: <TeamSkills /> },
      { path: "tasks/:team", element: <TeamTasks /> },
      { path: "teammates/:team/:handle", element: <TeammatePage /> },
      { path: "papercuts/:team", element: <Papercuts /> },
      { path: "teams/:team", element: <Team /> },
      { path: "audit/:team", element: <Audit /> },
      { path: "inbox", element: <InboxPage /> },
      { path: "redaction", element: <Redaction /> },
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

/** The workspace navigation, below the threads in the sidebar. A page is
 * listed only once its data exists (DESIGN rule) and only to people the
 * server would show it to. */
export const nav: { label: string; to: (team: string) => string; show: (c: NavContext) => boolean }[] = [
  { label: "Overview", to: () => "/", show: () => true },
  { label: "Usage", to: (team) => `/usage${team ? `?team=${encodeURIComponent(team)}` : ""}`, show: () => true },
  { label: "Machines", to: (team) => `/machines/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Tasks", to: (team) => `/tasks/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Teammates", to: (team) => `/teammates/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Notes", to: (team) => `/notes/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Skills", to: (team) => `/skills/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Teams", to: (team) => `/teams/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Papercuts", to: (team) => `/papercuts/${encodeURIComponent(team)}`, show: (c) => !!c.team },
  { label: "Audit", to: (team) => `/audit/${encodeURIComponent(team)}`, show: (c) => !!c.team && isTeamAdmin(c.teamRole) },
  { label: "Redaction", to: () => "/redaction", show: (c) => !!c.instanceAdmin },
];

/** The account pages. Browser extension, field notes and HLDD wait for their data. */
export const accountNav: { label: string; to: string }[] = [
  { label: "Wallet", to: "/account/wallet" },
  { label: "Security", to: "/account/security" },
  { label: "SSH keys", to: "/account/ssh-keys" },
  { label: "Your notes", to: "/account/notes" },
];

const TEAM_SECTIONS = ["machines", "tasks", "teams", "audit", "papercuts", "teammates", "notes", "skills"];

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
