import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { draftProblem } from "../src/pages/Skills";
import { routes } from "../src/routes";
import type { Me, SkillVersion, SkillsListing, TeamRole } from "../src/types";

// Team skills (docs/plans/skills.md): members write drafts; admins publish a
// version on a passing eval run, and retire versions.

let requests: { method: string; url: string; body: unknown }[];

function serve(listing: SkillsListing, role: TeamRole, publish: { status: number; body: unknown }) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    const url = new URL(input, "http://control.test").pathname;
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ method, url, body });
    const ok = (b: unknown, status = 200) => new Response(JSON.stringify(b), { status });
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === "/api/v1/me") return ok(me(role));
    if (url === "/api/v1/teams/acme/skills" && method === "GET") return ok(listing);
    if (url === "/api/v1/teams/acme/skills" && method === "POST")
      return ok({ id: "s9", name: (body as { name: string }).name, version: 1, state: "draft" }, 201);
    if (url.endsWith("/publish")) return ok(publish.body, publish.status);
    return ok({ error: `no fake for ${method} ${url}` }, 404);
  });
}

const me = (role: TeamRole): Me => ({
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role }],
  login: "alice",
});

const version = (extra: Partial<SkillVersion>): SkillVersion => ({
  id: "s1",
  name: "deploy",
  version: 1,
  description: "When you deploy.",
  body: "Run make deploy.",
  state: "draft",
  created_at_unix: Math.floor(Date.now() / 1000) - 60,
  created_by: "Alice",
  eval_run: null,
  published_at_unix: null,
  published_by: null,
  retired_at_unix: null,
  ...extra,
});

const listing = (skills: SkillVersion[], canManage: boolean): SkillsListing => ({
  skills,
  index_cap: 3000,
  index_used: 0,
  index_omitted: 0,
  can_manage: canManage,
});

function show() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return useRoutes(routes);
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/skills/acme"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("skills", () => {
  it("checks a draft as the server does", () => {
    expect(draftProblem("deploy", "When you deploy.", "Steps.")).toBeNull();
    expect(draftProblem("Deploy", "d", "b")).toMatch(/lower case/);
    expect(draftProblem("a--b", "d", "b")).toMatch(/single hyphens/);
    expect(draftProblem("deploy", "two\nlines", "b")).toMatch(/one line/);
    expect(draftProblem("deploy", "x".repeat(201), "b")).toMatch(/200/);
    expect(draftProblem("deploy", "d", "  ")).toMatch(/procedure/);
  });

  it("offers a member drafting only, and an admin publishing and retiring", async () => {
    serve(listing([version({})], false), "member", { status: 403, body: {} });
    show();
    await screen.findByText("When you deploy.");
    expect(screen.queryByRole("button", { name: /Publish deploy/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /More actions for deploy/ })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "More actions for deploy version 1" }));
    expect(screen.queryByRole("menuitem", { name: /Retire deploy/ })).toBeNull();
    expect(screen.getByRole("menuitem", { name: "Show procedure" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    expect(screen.getByRole("button", { name: "Save draft" })).toBeTruthy();
    cleanup();

    serve(listing([version({})], true), "admin", { status: 200, body: listing([version({ state: "published" })], true) });
    show();
    expect(await screen.findByRole("button", { name: "Publish deploy version 1" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "More actions for deploy version 1" }));
    expect(screen.getByRole("menuitem", { name: "Retire deploy version 1" })).toBeTruthy();
  });

  it("shows why a version cannot be published yet", async () => {
    serve(listing([version({})], true), "admin", {
      status: 409,
      body: { error: "a skill is published only on a passing `improve` run" },
    });
    const user = userEvent.setup();
    show();
    await user.click(await screen.findByRole("button", { name: "Publish deploy version 1" }));
    await waitFor(() => expect(document.body.textContent).toContain("passing `improve` run"));
    expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/teams/acme/skills/s1/publish")).toBe(true);
  });

  it("saves a draft, the next version of its name", async () => {
    serve(listing([], false), "member", { status: 403, body: {} });
    const user = userEvent.setup();
    show();
    await user.click(await screen.findByRole("button", { name: "New skill" }));
    await user.type(screen.getByLabelText("Name"), "db-migrations");
    await user.type(screen.getByLabelText("When to use it"), "When you add a migration.");
    await user.type(screen.getByLabelText("Procedure"), "Pick the next number.");
    await user.click(screen.getByRole("button", { name: "Save draft" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST")?.body).toEqual({
        name: "db-migrations",
        description: "When you add a migration.",
        body: "Pick the next number.",
      }),
    );
  });
});
