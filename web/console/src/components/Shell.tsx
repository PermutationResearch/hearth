import { Link, NavLink, Outlet, useLocation, useNavigate } from "react-router";
import { ApiError } from "../api";
import { useMe, useSignOut } from "../queries";
import { accountNav, nav, teamInPath, teamSwitchTarget } from "../routes";
import { ErrorNote } from "./ErrorNote";

/** Header, team switcher, navigation and the signed-in person; the pages
 * render below. Loading `/me` is also the sign-in gate: a 401 leaves for the
 * identity provider and comes back here. */
export function Shell() {
  const me = useMe();
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const signOut = useSignOut();
  const teams = me.data?.teams ?? [];
  const inPath = teamInPath(pathname);
  const team = inPath ?? teams[0]?.slug;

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
  const context = { team, teamRole: membership?.role };
  return (
    <div className="shell">
      <header className="topbar">
        <Link to="/" className="brand" aria-label="Hearth home">
          <img src="/favicon.svg" alt="" width="20" height="20" />
          <span>Hearth</span>
        </Link>
        {teams.length > 0 && (
          <label className="team-switcher">
            <span className="visually-hidden">Team</span>
            <select value={membership ? team : ""} onChange={(e) => navigate(teamSwitchTarget(pathname, e.target.value))}>
              {!membership && <option value="">Choose a team</option>}
              {teams.map((t) => (
                <option key={t.slug} value={t.slug}>
                  {t.name}
                </option>
              ))}
            </select>
          </label>
        )}
        <nav aria-label="Workspace" className="nav">
          {nav
            .filter((item) => item.show(context))
            .map((item) => (
              <NavLink key={item.label} to={item.to(team ?? "")} end>
                {item.label}
              </NavLink>
            ))}
        </nav>
        <div className="account">
          <nav aria-label="Account" className="nav">
            {accountNav.map((item) => (
              <NavLink key={item.label} to={item.to}>
                {item.label}
              </NavLink>
            ))}
          </nav>
          <span className="who" title={me.data.user.email ?? undefined}>
            {me.data.user.display_name ?? me.data.user.email}
          </span>
          <button
            type="button"
            className="quiet"
            disabled={signOut.isPending}
            onClick={() => signOut.mutate(undefined, { onSuccess: () => navigate("/signed-out", { replace: true }) })}
          >
            Sign out
          </button>
        </div>
      </header>
      {signOut.error && (
        <div className="page">
          <ErrorNote error={signOut.error} what="signing out" />
        </div>
      )}
      <main className="page" id="main">
        <Outlet />
      </main>
    </div>
  );
}
