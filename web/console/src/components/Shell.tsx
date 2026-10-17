import { Link, NavLink, Outlet, useMatch, useNavigate } from "react-router";
import { ApiError } from "../api";
import { useMe, useSignOut } from "../queries";
import { nav } from "../routes";
import { ErrorNote } from "./ErrorNote";

/** Header, team switcher, navigation and the signed-in person; the pages
 * render below. Loading `/me` is also the sign-in gate: a 401 leaves for the
 * identity provider and comes back here. */
export function Shell() {
  const me = useMe();
  const navigate = useNavigate();
  const signOut = useSignOut();
  const match = useMatch("/machines/:team/*");
  const teams = me.data?.teams ?? [];
  const team = match?.params.team ?? teams[0]?.slug;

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

  const known = teams.some((t) => t.slug === team);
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
            <select
              value={known ? team : ""}
              onChange={(e) => navigate(`/machines/${encodeURIComponent(e.target.value)}`)}
            >
              {!known && <option value="">Choose a team</option>}
              {teams.map((t) => (
                <option key={t.slug} value={t.slug}>
                  {t.name}
                </option>
              ))}
            </select>
          </label>
        )}
        {team && (
          <nav aria-label="Workspace" className="nav">
            {nav.map((item) => (
              <NavLink key={item.label} to={item.to(team)}>
                {item.label}
              </NavLink>
            ))}
          </nav>
        )}
        <div className="account">
          <span className="who" title={me.data.user.email}>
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
