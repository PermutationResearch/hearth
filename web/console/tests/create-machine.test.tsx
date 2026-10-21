import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { CreateMachineDialog } from "../src/pages/CreateMachineDialog";
import type { Image, Template } from "../src/types";

let posted: unknown[] = [];

/** The control plane for one create: its images, the team's templates, the create. */
function serve(images: Image[], templates: { status: number; body: unknown }) {
  posted = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const url = new URL(input, "http://control.test");
    const method = init.method ?? "GET";
    const reply = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });
    if (url.pathname === "/api/v1/csrf") return reply(200, { csrf: "t" });
    if (method === "GET" && url.pathname === "/api/v1/images") return reply(200, images);
    if (method === "GET" && url.pathname === "/api/v1/teams/acme/templates") return reply(templates.status, templates.body);
    if (method === "POST" && url.pathname === "/api/v1/teams/acme/machines") {
      posted.push(JSON.parse(init.body as string));
      return reply(201, { name: "dev" });
    }
    return reply(404, { error: `no fake for ${method} ${url.pathname}` });
  });
}

function show() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <CreateMachineDialog team="acme" open onClose={() => {}} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const ubuntu: Image = { name: "ubuntu", os: "ubuntu", size_gib: 2, host: "h1" };
const template = (name: string, hosts: Template["hosts"]): Template => ({
  id: name,
  team: "acme",
  name,
  os: "nixos",
  size_gib: 4,
  system: "x86_64-linux",
  manifest_sha256: "a".repeat(64),
  hosts,
});
const onH1 = [{ host: "h1", image: "build", recorded_at: "now" }];

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("offers the team's ready templates beside the images and creates from one by name", async () => {
  serve([ubuntu], { status: 200, body: [template("base", onH1), template("gone", [])] });
  const user = userEvent.setup();
  show();
  const select = await screen.findByLabelText("Image");
  await waitFor(() => expect(within(select).getByRole("option", { name: /base/ })).toBeTruthy());
  expect(within(select).queryByRole("option", { name: /gone/ })).toBeNull();
  await user.type(screen.getByLabelText("Name"), "dev");
  await user.selectOptions(select, "template:base");
  await user.click(screen.getByRole("button", { name: "Create" }));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0]).toEqual({ name: "dev", template: "base", vcpus: 2, mem_mib: 1024 });
});

it("still creates from an image when the team's templates cannot be listed", async () => {
  serve([ubuntu], { status: 403, body: { error: "no team acme, or no access to it" } });
  const user = userEvent.setup();
  show();
  const select = await screen.findByLabelText("Image");
  await waitFor(() => expect(within(select).getByRole("option", { name: /ubuntu/ })).toBeTruthy());
  await user.type(screen.getByLabelText("Name"), "dev");
  await user.click(screen.getByRole("button", { name: "Create" }));
  await waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0]).toEqual({ name: "dev", image: "ubuntu", vcpus: 2, mem_mib: 1024 });
});
