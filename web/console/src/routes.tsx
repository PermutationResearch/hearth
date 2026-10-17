import type { RouteObject } from "react-router";
import { Shell } from "./components/Shell";
import { Home } from "./pages/Home";
import { MachineDetail } from "./pages/MachineDetail";
import { MachinesList } from "./pages/MachinesList";
import { NotFound } from "./pages/NotFound";
import { SignedOut } from "./pages/SignedOut";

export const routes: RouteObject[] = [
  { path: "/signed-out", element: <SignedOut /> },
  {
    element: <Shell />,
    children: [
      { index: true, element: <Home /> },
      { path: "machines/:team", element: <MachinesList /> },
      { path: "machines/:team/:name", element: <MachineDetail /> },
      { path: "*", element: <NotFound /> },
    ],
  },
];

/** The navigation. A page is listed only once its data exists (DESIGN rule):
 * threads, AI usage, integrations, worktrees and bots arrive with later slices;
 * teams, audit and account pages with console piece 4. */
export const nav: { label: string; to: (team: string) => string }[] = [
  { label: "Machines", to: (team) => `/machines/${encodeURIComponent(team)}` },
];
