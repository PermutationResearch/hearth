import {
  Building2,
  ChevronDown,
  ChartNoAxesCombined,
  EyeOff,
  Gavel,
  House,
  Gauge,
  HardDrive,
  Inbox as InboxIcon,
  KeyRound,
  ListChecks,
  LogOut,
  type LucideIcon,
  Menu,
  PanelLeft,
  NotebookPen,
  Puzzle,
  ScrollText,
  Scissors,
  Server,
  Shield,
  SquarePen,
  StickyNote,
  Users,
  Wallet,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Link, NavLink, Outlet, useLocation, useNavigate, useOutletContext } from "react-router";
import { ApiError } from "../api";
import { shortAgo } from "../format";
import { notificationLink } from "../pages/InboxPage";
import { alertsOn } from "../browserAlerts";
import { useMe, useSignOut, useTeamThreads } from "../queries";
import { useInbox } from "../inbox/queries";
import { accountNav, nav, teamInPath, teamSwitchTarget } from "../routes";
import { threadPill } from "../threads";
import type { Inbox, Thread } from "../types";
import { ErrorNote } from "./ErrorNote";
import { useMedia, useOverlay } from "./useOverlay";
import { useSidebarResize } from "./useSidebarResize";
import { STROKE, StatusGlyph } from "./Glyphs";

const NAV_ICON: Record<string, LucideIcon> = {
  Overview: House,
  Usage: Gauge,
  Benchmarks: ChartNoAxesCombined,
  Machines: Server,
  Tasks: ListChecks,
  Teammates: Users,
  Notes: NotebookPen,
  Skills: Puzzle,
  Rules: Gavel,
  Teams: Building2,
  Papercuts: Scissors,
  Audit: ScrollText,
  Redaction: EyeOff,
  Hosts: HardDrive,
};

const ACCOUNT_ICON: Record<string, LucideIcon> = {
  Wallet,
  Security: Shield,
  "SSH keys": KeyRound,
  "Your notes": StickyNote,
};

const icon = (Icon: LucideIcon, size = 16) => <Icon size={size} strokeWidth={STROKE} aria-hidden="true" />;

/** What pages know of the workspace: the team the sidebar shows, and a way
 * to show another (a thread shows its own team's). */
export interface Workspace {
  team?: string;
  setTeam: (team: string) => void;
}

const NO_WORKSPACE: Workspace = { setTeam: () => {} };

export function useWorkspace(): Workspace {
  return useOutletContext<Workspace | undefined>() ?? NO_WORKSPACE;
}

const TEAM_KEY = "hearth.team";

function useSavedFlag(key: string) {
  const [value, setValue] = useState(() => {
    try { return localStorage.getItem(key) === "true"; } catch { return false; }
  });
  return [value, (next: boolean) => {
    setValue(next);
    try { localStorage.setItem(key, String(next)); } catch { /* Optional preference. */ }
  }] as const;
}

function NavigationGroup({ title, children }: { title: string; children: React.ReactNode }) {
  const [folded, setFolded] = useSavedFlag(`hearth.nav.${title}.folded`);
  return <div className="nav-group">
    <button type="button" className="side-nav-label" aria-expanded={!folded}
      aria-controls={`nav-${title}`} onClick={() => setFolded(!folded)}>
      {title}<ChevronDown size={12} aria-hidden="true" />
    </button>
    <div id={`nav-${title}`} hidden={folded}>{children}</div>
  </div>;
}

function savedTeam(): string | undefined {
  try {
    return localStorage.getItem(TEAM_KEY) ?? undefined;
  } catch {
    return undefined;
  }
}

/**
 * The workspace (docs/plans/console-c2-chat.md C2-D1), laid out as T3 Code
 * is: a sidebar with New thread and the team's threads grouped by machine,
 * each with its status, then the workspace pages and the account; the page
 * beside it. On a phone the sidebar is a drawer behind a menu button.
 * Loading `/me` is also the sign-in gate: a 401 leaves for the identity
 * provider and comes back here.
 */
export function Shell() {
  const me = useMe();
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const signOut = useSignOut();
  const inbox = useInbox();
  useBrowserAlerts(inbox.data);
  const [chosen, setChosen] = useState<string | undefined>(savedTeam);
  const [drawer, setDrawer] = useState(false);
  const [collapsed, setCollapsed] = useSavedFlag("hearth.sidebar.collapsed");
  const reopen = useRef<HTMLButtonElement>(null);
  const focusReopen = useRef(false);
  const focusSidebar = useRef(false);
  const closeSidebar = useRef<HTMLButtonElement>(null);
  const resize = useSidebarResize(keyboard => { if (keyboard) focusReopen.current = true; setCollapsed(true); });
  useEffect(() => {
    if (collapsed && focusReopen.current) { reopen.current?.focus(); focusReopen.current = false; }
    if (!collapsed && focusSidebar.current) { closeSidebar.current?.focus(); focusSidebar.current = false; }
  }, [collapsed]);
  const setTeam = useCallback((slug: string) => {
    setChosen(slug);
    try {
      localStorage.setItem(TEAM_KEY, slug);
    } catch {
      // Remembering is a convenience.
    }
  }, []);
  // Going somewhere closes the drawer. Open on a small screen it is modal
  // (A20): the page behind is inert, focus moves in and back, Escape closes.
  useEffect(() => setDrawer(false), [pathname]);
  const sidebar = useRef<HTMLElement>(null);
  const mainCol = useRef<HTMLDivElement>(null);
  const small = useMedia("(max-width: 767px)");
  useOverlay(drawer && small, sidebar, mainCol, () => setDrawer(false));

  const teams = me.data?.teams ?? [];
  const team = teamInPath(pathname) ?? (teams.some((t) => t.slug === chosen) ? chosen : teams[0]?.slug);

  if (me.isPending || (me.error instanceof ApiError && me.error.status === 401)) {
    return <p className="loading" role="status">Loading…</p>;
  }
  if (me.error) {
    return (
      <main className="page">
        <ErrorNote error={me.error} what="your account" />
      </main>
    );
  }

  const membership = teams.find((t) => t.slug === team);
  const context = { team, teamRole: membership?.role, instanceAdmin: me.data?.user.instance_admin };
  const unread = inbox.data?.unread ?? 0;
  const chat = pathname.startsWith("/threads/") || pathname.startsWith("/chat/");
  const groups: { title?: string; items: typeof nav }[] = [{ items: [] }];
  for (const item of nav) {
    if (item.section) groups.push({ title: item.section, items: [] });
    if (item.show(context)) groups[groups.length - 1].items.push(item);
  }
  return (
    <div ref={resize.workspace} className="workspace" style={{ "--sidebar-width": `${resize.width}px` } as React.CSSProperties} data-sidebar={collapsed ? "closed" : undefined} data-drawer={drawer ? "open" : undefined}>
      <aside ref={sidebar} className="sidebar" id="sidebar" aria-label="Sidebar" tabIndex={-1} hidden={!small && collapsed}>
        <div className="side-top">
          <Link to="/" className="brand" aria-label="Hearth home">
            <img src="/favicon.svg" alt="" width="18" height="18" />
            <span>Hearth</span>
          </Link>
          <button ref={closeSidebar} type="button" className="icon-button sidebar-close" aria-label="Close sidebar" title="Close sidebar"
            aria-controls="sidebar" aria-expanded={small ? drawer : !collapsed}
            onClick={() => { if (small) setDrawer(false); else { focusReopen.current = true; setCollapsed(true); } }}>
            {icon(PanelLeft, 18)}
          </button>
          {teams.length > 0 && (
            <label className="team-switcher">
              <span className="visually-hidden">Team</span>
              <select
                value={membership ? team : ""}
                onChange={(e) => {
                  setTeam(e.target.value);
                  navigate(teamSwitchTarget(pathname, e.target.value));
                }}
              >
                {!membership && <option value="">Choose a team</option>}
                {teams.map((t) => (
                  <option key={t.slug} value={t.slug}>
                    {t.name}
                  </option>
                ))}
              </select>
              {icon(ChevronDown, 14)}
            </label>
          )}
          {teams.length === 0 && <Link className="team-setup-link" to="/teams">Set up team {icon(ChevronDown, 12)}</Link>}
        </div>
        <nav aria-label="Workspace" className="side-nav">
          {groups.map((group, i) => {
            const links = group.items.map(item => <NavLink key={item.label} to={item.to(team ?? "")} end={item.label !== "Teams"}>
              {icon(NAV_ICON[item.label] ?? House)}{item.label}
            </NavLink>);
            return group.title ? <NavigationGroup key={group.title} title={group.title}>{links}</NavigationGroup>
              : <div key={i}>{links}</div>;
          })}
        </nav>
        {membership && (
          <>
            <div className="side-section">
              <span>Threads</span>
              <Link to="/" className="icon-button" aria-label="New thread" title="New thread">
                {icon(SquarePen, 15)}
              </Link>
            </div>
            <ThreadList team={membership.slug} current={pathname} />
          </>
        )}
        <div className="side-foot">
          <nav aria-label="Account" className="side-nav">
            <NavLink to="/inbox" aria-label={unread ? `Inbox, ${unread} unread` : "Inbox"}>
              {icon(InboxIcon)}
              Inbox
              {unread > 0 && (
                <span className="count" aria-hidden="true">
                  {unread}
                </span>
              )}
            </NavLink>
            {accountNav.map((item) => (
              <NavLink key={item.label} to={item.to}>
                {icon(ACCOUNT_ICON[item.label] ?? Shield)}
                {item.label}
              </NavLink>
            ))}
          </nav>
          <div className="who-row">
            <span className="avatar" aria-hidden="true">
              {(me.data.user.display_name ?? me.data.user.email ?? "?").slice(0, 1).toUpperCase()}
            </span>
            <span className="who" title={me.data.user.email ?? undefined}>
              {me.data.user.display_name ?? me.data.user.email}
            </span>
            <button
              type="button"
              className="icon-button"
              aria-label="Sign out"
              title="Sign out"
              disabled={signOut.isPending}
              onClick={() => signOut.mutate(undefined, { onSuccess: () => navigate("/signed-out", { replace: true }) })}
            >
              {icon(LogOut, 15)}
            </button>
          </div>
        </div>
      </aside>
      {!small && !collapsed && <div className="sidebar-resize" role="separator" aria-label="Resize sidebar" aria-orientation="vertical"
        aria-controls="sidebar" aria-valuemin={0} aria-valuemax={Math.min(480, Math.round(window.innerWidth * .45))} aria-valuenow={resize.width} tabIndex={0}
        onPointerDown={resize.onPointerDown} onPointerMove={resize.onPointerMove} onPointerUp={resize.onPointerUp}
        onPointerCancel={resize.onPointerCancel} onKeyDown={resize.onKeyDown} />}
      {drawer && <div className="scrim" aria-hidden="true" onClick={() => setDrawer(false)} />}
      <div ref={mainCol} className="main-col">
        <header className="desktopbar" hidden={!collapsed}>
          <button ref={reopen} type="button" className="icon-button" aria-label="Open sidebar" title="Open sidebar"
            aria-controls="sidebar" aria-expanded={false} onClick={() => { focusSidebar.current = true; setCollapsed(false); }}>{icon(PanelLeft, 18)}</button>
          <Link to="/" className="brand">Hearth</Link>
        </header>
        <header className="mobilebar">
          <button
            type="button"
            className="icon-button"
            aria-expanded={drawer}
            aria-controls="sidebar"
            aria-label={unread ? `Menu, ${unread} unread` : "Menu"}
            onClick={() => setDrawer(!drawer)}
          >
            {icon(Menu, 18)}
            {unread > 0 && <span className="count dot-count" aria-hidden="true" />}
          </button>
          <Link to="/" className="brand" aria-label="Hearth home">
            <img src="/favicon.svg" alt="" width="18" height="18" />
            <span>Hearth</span>
          </Link>
        </header>
        {signOut.error && (
          <div className="page">
            <ErrorNote error={signOut.error} what="signing out" />
          </div>
        )}
        <main className={chat ? "chat-page" : "page"} id="main">
          <Outlet context={{ team, setTeam } satisfies Workspace} />
        </main>
      </div>
    </div>
  );
}

/** How many threads a machine shows before "Show all". */
const PER_MACHINE = 6;

/** The team's threads, grouped by machine in order of their latest
 * activity, each with T3 Code's status pill (or how long ago it moved). */
function ThreadList({ team, current }: { team: string; current: string }) {
  const threads = useTeamThreads(team);
  const groups: { machine: string | null; threads: Thread[] }[] = [];
  for (const t of threads.data ?? []) {
    const g = groups.find((x) => x.machine === t.machine);
    if (g) g.threads.push(t);
    else groups.push({ machine: t.machine, threads: [t] });
  }
  const slug = encodeURIComponent(team);
  return (
    <nav aria-label="Threads" className="thread-nav">
      {threads.isPending && <p className="dim small">Loading…</p>}
      {threads.error && <p className="dim small">The threads could not be loaded.</p>}
      {threads.data?.length === 0 && <p className="dim small">No threads yet.</p>}
      {groups.map((g) => (
        <div key={g.machine ?? ""} className="thread-group">
          <h2 className="group-name">
            {g.machine ? (
              <Link to={`/machines/${slug}/${encodeURIComponent(g.machine)}/threads`}>
                {icon(Server, 13)}
                {g.machine}
              </Link>
            ) : (
              <span>deleted machine</span>
            )}
          </h2>
          <ul>
            {g.threads.slice(0, PER_MACHINE).map((t) => {
              const pill = threadPill(t.state);
              const to = `/threads/${encodeURIComponent(t.id)}`;
              return (
                <li key={t.id}>
                  <Link to={to} className="thread-link" aria-current={current === to ? "page" : undefined}>
                    <span className="thread-status">
                      <StatusGlyph state={t.state} />
                    </span>
                    <span className="thread-title" title={t.title}>{t.title}</span>
                    {pill ? (
                      <span className={`pill pill-${pill.tone}`}>{pill.label}</span>
                    ) : (
                      <span className="when">{shortAgo(t.updated_at_unix)}</span>
                    )}
                  </Link>
                </li>
              );
            })}
          </ul>
          {g.machine && g.threads.length > PER_MACHINE && (
            <Link to={`/machines/${slug}/${encodeURIComponent(g.machine)}/threads`} className="show-all small">
              Show all ({g.threads.length})
            </Link>
          )}
        </div>
      ))}
    </nav>
  );
}

/** Show notifications that arrive while the console is open, if this
 * browser opted in (InboxPage). The first load only notes what is there. */
function useBrowserAlerts(inbox: Inbox | undefined) {
  const seen = useRef<number | null>(null);
  const navigate = useNavigate();
  useEffect(() => {
    if (!inbox) return;
    const newest = inbox.items.reduce((max, n) => Math.max(max, n.id), 0);
    if (seen.current === null) {
      seen.current = newest;
      return;
    }
    if (alertsOn()) {
      for (const n of [...inbox.items].reverse()) {
        if (n.id <= seen.current || n.read_at_unix != null) continue;
        const shown = new Notification(n.title, { body: n.body, tag: `hearth-${n.id}` });
        shown.onclick = () => {
          window.focus();
          navigate(notificationLink(n));
        };
      }
    }
    seen.current = Math.max(seen.current, newest);
  }, [inbox, navigate]);
}
