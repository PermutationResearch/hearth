import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type { Machine, MachineRole, Me } from "../src/types";

const me: Me = {
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [
    { slug: "acme", name: "Acme", role: "member" },
    { slug: "lab", name: "Lab", role: "member" },
  ],
};

const machine = (role: MachineRole | null, state: Machine["state"] = "stopped"): Machine => ({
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
});

let requests: { method: string; url: string }[];

/** Serve the routes the detail page reads; record every request. */
function serve(m: Machine) {
  requests = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    requests.push({ method, url });
    const ok = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
    if (url === "/api/v1/me") return ok(me);
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === "/api/v1/teams/acme/machines/dev" && method === "GET") return ok(m);
    if (url === "/api/v1/teams/acme/machines/dev" && method === "DELETE") return new Response(null, { status: 204 });
    if (url === "/api/v1/teams/acme/machines") return ok([]);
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
  it.each([
    ["viewer", [], ["Start", "Share", "Resize…", "Delete…"]],
    ["editor", ["Start"], ["Share", "Resize…", "Delete…"]],
    ["owner", ["Start", "Share", "Resize…", "Clone…", "Delete…"], []],
  ] as const)("shows a %s only the controls the server would allow", async (role, shown, hidden) => {
    serve(machine(role));
    show("/machines/acme/dev");
    await screen.findByRole("heading", { name: "dev" });
    for (const name of shown) expect(screen.getByRole("button", { name }), name).toBeTruthy();
    for (const name of hidden) expect(screen.queryByRole("button", { name }), name).toBeNull();
    const connect = screen.queryByRole("heading", { name: "Connect" });
    expect(connect !== null, "connect needs ssh, which needs editor").toBe(role !== "viewer");
  });

  it("deletes only once the name is typed exactly, then goes back to the list", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev");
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
    show("/machines/acme/dev");
    await user.click(await screen.findByRole("button", { name: "Delete…" }));
    await user.type(screen.getByLabelText("Type dev to confirm"), "dev");
    expect(screen.getByText("Stop dev before deleting it.")).toBeTruthy();
    expect((screen.getByRole("button", { name: "Delete machine" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("puts the cursor in the dialog's first field", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show("/machines/acme/dev");
    await user.click(await screen.findByRole("button", { name: "Clone…" }));
    expect(document.activeElement).toBe(screen.getByLabelText("New machine name"));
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
