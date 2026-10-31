import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import { Accounts } from "../src/pages/MachineSettings";
import { keys, useGrantActions, useMachineActions, useMemberActions } from "../src/queries";
import type { Machine, MachineAccount, MachineRole, Me } from "../src/types";

const me: Me = {
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [
    { slug: "acme", name: "Acme", role: "member" },
    { slug: "lab", name: "Lab", role: "member" },
  ],
  login: "alice",
};

const accounts: MachineAccount[] = [
  { email: "alice@example.test", display_name: "Alice", login: "alice", uid: 2000, status: "reprovision_required" },
  { email: "bob@example.test", display_name: null, login: "bob", uid: 2001, status: "next_start" },
  { email: "carol@example.test", display_name: null, login: "carol", uid: 2002, status: "locked" },
];

const machine = (
  role: MachineRole | null,
  state: Machine["state"] = "stopped",
  canShare: boolean = role === "owner",
): Machine => ({
  id: "m1",
  team_id: "t1",
  name: "dev",
  host_id: "h1",
  host_machine_name: "m-0123456789ab",
  image: "ubuntu",
  vcpus: 2,
  mem_mib: 1024,
  disk_gib: 10,
  state,
  last_stop: "clean",
  guest_ip: "172.30.0.2",
  guest_host_key: null,
  idle_stop_minutes: 30,
  cloned_from: null,
  my_role: role,
  can_share: canShare,
});

let requests: { method: string; url: string; body?: unknown }[];

/** Serve the routes the detail page reads; record every request. */
function serve(m: Machine, reprovision: () => Promise<string | undefined> = async () => undefined) {
  requests = [];
  let roster = accounts.map((a) => ({ ...a }));
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    requests.push({ method, url, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const ok = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
    if (url === "/api/v1/me") return ok(me);
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === "/api/v1/teams/acme/machines/dev" && method === "GET") return ok(m);
    if (url === "/api/v1/teams/acme/machines/dev" && method === "DELETE") return new Response(null, { status: 204 });
    if (url === "/api/v1/teams/acme/machines") return ok([]);
    if (url === "/api/v1/teams/acme/machines/dev/accounts") return ok(roster);
    if (url === "/api/v1/teams/acme/machines/dev/accounts/reprovision" && method === "POST") {
      const error = await reprovision();
      if (error) return ok({ error }, 409);
      m = { ...m, state: "running" };
      roster = roster.map((a) => a.status === "locked" ? a : { ...a, status: "active" });
      return ok(m);
    }
    return ok({ error: `no fake for ${method} ${url}` }, 404);
  });
}

function Where() {
  return <output data-testid="where">{useLocation().pathname}</output>;
}

function show(path: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return (
      <>
        {useRoutes(routes)}
        <Where />
      </>
    );
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("machine detail", () => {
  it("allows CPU changes without inventing an unknown disk size", async () => {
    serve({ ...machine("owner"), disk_gib: null });
    const user = userEvent.setup();
    show("/machines/acme/dev#manage");
    await user.click(await screen.findByRole("button", { name: "Resize…" }));
    expect((screen.getByLabelText("Disk (GiB)") as HTMLInputElement).value).toBe("");
    const cpus = screen.getByLabelText("vCPUs");
    await user.clear(cpus);
    await user.type(cpus, "3");
    expect((screen.getByRole("button", { name: "Resize" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it.each([
    ["grant", "active", "locks_at_next_start"],
    ["membership", "active", "locks_at_next_start"],
    ["start", "next_start", "active"],
    ["start", "reprovision_required", "reprovision_required"],
  ] as const)("refreshes account eligibility after %s changes", async (operation, initial, result) => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const base = "/api/v1/teams/acme/machines/dev";
    let status: MachineAccount["status"] = initial;
    const mutation = {
      grant: `${base}/grants/bob%40example.test`,
      membership: "/api/v1/teams/acme/members/bob%40example.test",
      start: `${base}/start`,
    }[operation];
    vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
      const ok = (body: unknown) => new Response(JSON.stringify(body), { status: 200 });
      if (url === "/api/v1/csrf") return ok({ csrf: "t" });
      if (url === `${base}/accounts`) return ok([{ ...accounts[1], status }]);
      if (url === mutation && init.method === (operation === "start" ? "POST" : "DELETE")) {
        status = result;
        return ok({});
      }
      return new Response(null, { status: 404 });
    });
    function Change() {
      const grants = useGrantActions("acme", "dev");
      const members = useMemberActions("acme");
      const machine = useMachineActions("acme", "dev");
      return <button onClick={() => {
        if (operation === "grant") grants.revoke.mutate("bob@example.test");
        else if (operation === "membership") members.remove.mutate("bob@example.test");
        else machine.start.mutate();
      }}>Apply change</button>;
    }
    render(<QueryClientProvider client={client}><MemoryRouter>
      <Accounts team="acme" m={machine("owner")} owner={true} />
      <Change />
    </MemoryRouter></QueryClientProvider>);
    const panel = await screen.findByRole("region", { name: "Accounts" });
    await within(panel).findByRole("row", { name: /bob/ });
    await userEvent.setup().click(screen.getByRole("button", { name: "Apply change" }));
    await waitFor(() => expect(client.getQueryData<MachineAccount[]>(keys.accounts("acme", "dev"))?.[0].status).toBe(result));
    if (result === "locks_at_next_start") {
      await within(panel).findByText("locked at next start");
    }
    if (result === "reprovision_required") {
      expect(within(panel).getByText("re-provision required (quarantined)")).toBeTruthy();
    }
  });

  it.each([
    ["viewer", [], ["Start", "Share", "Resize…", "Delete…"]],
    ["editor", ["Start"], ["Share", "Resize…", "Delete…"]],
    ["owner", ["Start", "Share", "Resize…", "Clone…", "Delete…"], []],
  ] as const)("shows a %s only the controls the server would allow", async (role, shown, hidden) => {
    serve(machine(role));
    show("/machines/acme/dev#manage");
    await screen.findByRole("heading", { name: "dev" });
    for (const name of shown) expect(screen.getByRole("button", { name }), name).toBeTruthy();
    for (const name of hidden) expect(screen.queryByRole("button", { name }), name).toBeNull();
    const sections = screen.getByRole("navigation", { name: "Machine sections" });
    const connect = within(sections).queryByRole("link", { name: "Connect" });
    expect(connect !== null, "connect needs ssh, which needs editor").toBe(role !== "viewer");
  });

  it("lets a team admin with no role grant, and nothing else", async () => {
    serve(machine(null, "stopped", true));
    show("/machines/acme/dev#connect");
    await screen.findByRole("heading", { name: "dev" });
    expect(screen.getByRole("button", { name: "Share" })).toBeTruthy();
    for (const name of ["Start", "Resize…", "Clone…", "Delete…"]) {
      expect(screen.queryByRole("button", { name }), name).toBeNull();
    }
    const sections = screen.getByRole("navigation", { name: "Machine sections" });
    expect(within(sections).queryByRole("link", { name: "Connect" }), "no role, no connection tab").toBeNull();
    expect(screen.queryByRole("heading", { name: "Connect" }), "asking for it by address shows the overview").toBeNull();
  });

  it("deletes only once the name is typed exactly, then goes back to the list", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev#manage");
    await user.click(await screen.findByRole("button", { name: "Delete…" }));
    const confirm = screen.getByRole("button", { name: "Delete machine" }) as HTMLButtonElement;
    const input = screen.getByLabelText("Type dev to confirm");
    expect(confirm.disabled).toBe(true);
    await user.type(input, "de");
    expect(confirm.disabled, "a prefix is not the name").toBe(true);
    await user.type(input, "v ");
    expect(confirm.disabled, "nor is the name with a trailing space").toBe(true);
    await user.type(input, "{Backspace}");
    expect(confirm.disabled).toBe(false);
    expect(requests.some((r) => r.method === "DELETE"), "nothing deleted before confirming").toBe(false);
    await user.click(confirm);
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/machines/acme"));
    expect(requests.filter((r) => r.method === "DELETE").map((r) => r.url)).toEqual(["/api/v1/teams/acme/machines/dev"]);
    const after = requests.slice(requests.findIndex((r) => r.method === "DELETE") + 1);
    expect(
      after.filter((r) => r.url === "/api/v1/teams/acme/machines/dev"),
      "the deleted machine is not fetched again",
    ).toEqual([]);
  });

  it("refuses to delete a running machine, as the host does", async () => {
    serve(machine("owner", "running"));
    const user = userEvent.setup();
    show("/machines/acme/dev#manage");
    await user.click(await screen.findByRole("button", { name: "Delete…" }));
    await user.type(screen.getByLabelText("Type dev to confirm"), "dev");
    expect(screen.getByText("Stop dev before deleting it.")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Delete machine" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("puts the cursor in the dialog's first field", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev#manage");
    await user.click(await screen.findByRole("button", { name: "Clone…" }));
    expect(document.activeElement).toBe(screen.getByLabelText("New machine name"));
  });

  it("lets an owner explicitly re-provision a stopped machine, then refreshes accounts and machine state", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev#accounts");
    const section = await screen.findByRole("region", { name: "Accounts" });
    await within(section).findByText("re-provision required (quarantined)");
    expect(section.textContent).toContain("starts the stopped machine");
    expect(section.textContent).toContain("created at next start");
    expect(section.textContent).toContain("locked, home kept");
    expect(within(section).queryByRole("checkbox")).toBeNull();
    expect(requests.some((r) => r.method === "POST")).toBe(false);
    await user.click(within(section).getByRole("button", { name: "Re-provision accounts and start" }));
    await waitFor(() => expect(requests.filter((r) => r.method === "POST")).toEqual([{
      method: "POST",
      url: "/api/v1/teams/acme/machines/dev/accounts/reprovision",
      body: undefined,
    }]));
    await waitFor(() => expect(within(section).getByRole("row", { name: /alice/ }).textContent).toContain("active"));
    await waitFor(() => expect(screen.getByRole("status", { name: "Machine state" }).textContent).toContain("Running"));
    expect(within(section).queryByText("re-provision required (quarantined)")).toBeNull();
    expect((within(section).getByRole("button") as HTMLButtonElement).disabled).toBe(true);
    const refreshed = requests.slice(requests.findIndex((r) => r.method === "POST") + 1);
    for (const url of ["/api/v1/teams/acme/machines/dev", "/api/v1/teams/acme/machines/dev/accounts"]) {
      expect(refreshed.some((r) => r.method === "GET" && r.url === url), url).toBe(true);
    }
  });

  it.each(["editor", "viewer", null] as const)("shows quarantine without a re-provision action to %s", async (role) => {
    serve(machine(role, "stopped", true));
    show("/machines/acme/dev#accounts");
    const section = await screen.findByRole("region", { name: "Accounts" });
    await within(section).findByText("re-provision required (quarantined)");
    expect(within(section).queryByRole("button")).toBeNull();
    expect(within(section).queryByRole("checkbox")).toBeNull();
    expect(requests.some((r) => r.method !== "GET")).toBe(false);
  });

  it.each(["running", "creating"] as const)("never stops a %s machine to re-provision accounts", async (state) => {
    serve(machine("owner", state));
    const user = userEvent.setup();
    show("/machines/acme/dev#accounts");
    const button = await screen.findByRole("button", { name: "Re-provision accounts and start" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    await user.click(button);
    expect(requests.some((r) => r.method === "POST")).toBe(false);
  });

  it("disables re-provisioning while pending and leaves quarantine visible until success", async () => {
    let finish!: (error?: string) => void;
    const pending = new Promise<string | undefined>((resolve) => { finish = resolve; });
    serve(machine("owner"), () => pending);
    const user = userEvent.setup();
    show("/machines/acme/dev#accounts");
    await screen.findByText("re-provision required (quarantined)");
    await user.click(screen.getByRole("button", { name: "Re-provision accounts and start" }));
    const button = await screen.findByRole("button", { name: "Re-provisioning accounts…" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText("re-provision required (quarantined)")).toBeTruthy();
    await user.click(button);
    await waitFor(() => expect(requests.filter((r) => r.method === "POST")).toHaveLength(1));
    finish();
    await waitFor(() => expect(screen.queryByText("re-provision required (quarantined)")).toBeNull());
  });

  it("shows a failed re-provision receipt without clearing quarantine or starting the machine", async () => {
    serve(machine("owner"), async () => "Unprivileged account receipt missing; quarantine retained");
    const user = userEvent.setup();
    show("/machines/acme/dev#accounts");
    await screen.findByText("re-provision required (quarantined)");
    await user.click(screen.getByRole("button", { name: "Re-provision accounts and start" }));
    await screen.findByText(/Unprivileged account receipt missing/);
    expect(screen.getByText("re-provision required (quarantined)")).toBeTruthy();
    expect(screen.getByRole("status", { name: "Machine state" }).textContent).toContain("Stopped");
    await waitFor(() => expect((screen.getByRole("button", { name: "Re-provision accounts and start" }) as HTMLButtonElement).disabled).toBe(false));
  });

  it("tells people they log in as themselves, and opens VS Code in their home", async () => {
    serve(machine("editor"));
    show("/machines/acme/dev#connect");
    const connect = (await screen.findByRole("heading", { name: "Connect" })).closest("section")!;
    await waitFor(() => expect(connect.textContent).toContain("You log in as alice, not root"));
    expect(screen.getByRole("link", { name: "Open in VS Code" }).getAttribute("href")).toBe(
      "vscode://vscode-remote/ssh-remote+dev.acme.hearth/home/alice",
    );
  });

  it("shows one section per tab, picked by the address, live state first", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev");
    await screen.findByRole("heading", { name: "dev" });
    expect(screen.getByLabelText(/^(Resources in use|Configured resources)$/), "the overview leads with usage").toBeTruthy();
    expect(screen.queryByRole("region", { name: "Accounts" }), "accounts wait for their tab").toBeNull();
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull();
    const sections = screen.getByRole("navigation", { name: "Machine sections" });
    expect(within(sections).getByRole("link", { name: "Overview" }).getAttribute("aria-current")).toBe("page");
    await user.click(within(sections).getByRole("link", { name: "Accounts" }));
    await screen.findByRole("region", { name: "Accounts" });
    expect(screen.queryByLabelText(/^(Resources in use|Configured resources)$/), "the overview is gone").toBeNull();
    expect(within(sections).getByRole("link", { name: "Accounts" }).getAttribute("aria-current")).toBe("page");
    expect(screen.getByTestId("where").textContent).toBe("/machines/acme/dev");
  });

  it("offers every team the person belongs to in the switcher", async () => {
    serve(machine("viewer"));
    const user = userEvent.setup();
    show("/machines/acme/dev");
    const switcher = (await screen.findByLabelText("Team")) as HTMLSelectElement;
    expect([...switcher.options].map((o) => o.textContent)).toEqual(["Acme", "Lab"]);
    expect(switcher.value).toBe("acme");
    await user.selectOptions(switcher, "lab");
    expect(screen.getByTestId("where").textContent).toBe("/machines/lab");
  });
});
