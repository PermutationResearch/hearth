import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { ProviderField } from "../src/components/ProviderField";

const advertised = [
  { id: "builtin", display_name: "Built-in", availability: { state: "available" } },
  { id: "codex", display_name: "Codex", availability: { state: "disabled", reason: "Qualification pending" } },
  { id: "claude_agent", display_name: "Claude", availability: { state: "unavailable", reason: "Adapter is not installed" } },
];
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
const show = (body: unknown, status = 200, value = "builtin") => {
  const paths: string[] = [];
  vi.stubGlobal("fetch", async (path: string) => {
    paths.push(path);
    return new Response(JSON.stringify(body), { status });
  });
  const onChange = vi.fn();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}><ProviderField team="my team" machine="dev box" value={value} onChange={onChange} /></QueryClientProvider>);
  return { paths, onChange };
};

it("keeps the builtin default and explains disabled choices from the machine registry", async () => {
  const { paths } = show(advertised);
  const codex = await screen.findByRole("option", { name: "Codex — Qualification pending" });
  expect((codex as HTMLOptionElement).disabled).toBe(true);
  expect((screen.getByRole("option", { name: "Claude — Adapter is not installed" }) as HTMLOptionElement).disabled).toBe(true);
  expect((screen.getByRole("combobox", { name: "Provider" }) as HTMLSelectElement).value).toBe("builtin");
  expect(paths).toContain("/api/v1/teams/my%20team/machines/dev%20box/providers");
});

it("lets the user choose only an advertised available provider", async () => {
  const { onChange } = show(advertised.map(provider => provider.id === "codex" ? { ...provider, availability: { state: "available" } } : provider));
  const select = screen.getByRole("combobox", { name: "Provider" });
  await screen.findByRole("option", { name: "Codex" });
  await userEvent.selectOptions(select, "codex");
  expect(onChange).toHaveBeenCalledWith("codex");
  await userEvent.selectOptions(select, "claude_agent");
  expect(onChange).toHaveBeenCalledTimes(1);
});

it("reports registry failures without advertising an external provider as available", async () => {
  show({ error: "Registry unreachable" }, 503);
  await screen.findByRole("alert");
  expect((screen.getByRole("combobox", { name: "Provider" }) as HTMLSelectElement).value).toBe("builtin");
  expect(screen.queryByRole("option", { name: "Codex" })).toBeNull();
});

it("retains a now unavailable configured provider without silently selecting builtin", async () => {
  show(advertised, 200, "retired-provider");
  await waitFor(() => expect((screen.getByRole("combobox", { name: "Provider" }) as HTMLSelectElement).value).toBe("retired-provider"));
  expect((screen.getByRole("option", { name: "Current provider — unavailable on this machine" }) as HTMLOptionElement).disabled).toBe(true);
});
