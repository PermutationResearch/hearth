import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { ControlStrip } from "../src/harness/ControlStrip";
import { BUNDLED_PROFILES } from "../src/harness/profile";

afterEach(cleanup);

function Controls({ pending = 0, canStop = false, onStop = () => {} }: { pending?: number; canStop?: boolean; onStop?: () => void }) {
  const [profile, setProfile] = useState(BUNDLED_PROFILES[0]);
  return <><ControlStrip profile={profile} onApply={setProfile} onRestore={() => setProfile(BUNDLED_PROFILES[0])}
    runtime="Built-in · chat" workspace="dev · /workspace" connected={false} pending={pending} canStop={canStop} onStop={onStop}
    commerce={<label>Wallet note<input aria-label="Wallet note" /></label>} /><button type="button">Conversation action</button></>;
}

it("discloses wallet controls without losing their mounted state across closing or changing layouts", async () => {
  render(<Controls />);
  const wallet = screen.getByRole("button", { name: "Wallet" });
  expect(wallet.getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByRole("textbox", { name: "Wallet note" })).toBeNull();
  await userEvent.click(wallet);
  const note = screen.getByRole("textbox", { name: "Wallet note" });
  await userEvent.type(note, "Keep this wallet state");
  await userEvent.click(screen.getByRole("button", { name: "Appearance" }));
  await userEvent.selectOptions(screen.getByRole("combobox", { name: "Interface" }), "chatgpt-style");
  await userEvent.click(wallet);
  expect(screen.getByRole("textbox", { name: "Wallet note" })).toBe(note);
  expect(note).toHaveProperty("value", "Keep this wallet state");
});

it("closes panels with Escape or an outside click and returns keyboard focus", async () => {
  render(<Controls />);
  const wallet = screen.getByRole("button", { name: "Wallet" });
  await userEvent.click(wallet);
  await userEvent.click(screen.getByRole("textbox", { name: "Wallet note" }));
  await userEvent.keyboard("{Escape}");
  expect(wallet.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(wallet);
  await userEvent.click(wallet);
  await userEvent.click(screen.getByRole("button", { name: "Conversation action" }));
  expect(wallet.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Conversation action" }));
});

it("keeps pending approvals and stopping accessible while session details and restore are disclosed", async () => {
  const stop = vi.fn();
  render(<Controls pending={2} canStop onStop={stop} />);
  expect(screen.getByRole("status").textContent).toBe("2 approvals pending");
  expect(screen.queryByRole("region", { name: "Session details" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Restore layout" })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Stop session" }));
  expect(stop).toHaveBeenCalledOnce();
  await userEvent.click(screen.getByRole("button", { name: "Session details" }));
  expect(screen.getByRole("region", { name: "Session details" }).textContent).toContain("Built-in · chat");
  await userEvent.click(screen.getByRole("button", { name: "Appearance" }));
  expect(screen.getByRole("button", { name: "Restore layout" })).toBeTruthy();
});

it("leaves an active wallet dialog in control of Escape", async () => {
  render(<><Controls /><div role="dialog" aria-label="Wallet confirmation"><button type="button">Confirm in wallet</button></div></>);
  const wallet = screen.getByRole("button", { name: "Wallet" });
  await userEvent.click(wallet);
  await userEvent.click(screen.getByRole("button", { name: "Confirm in wallet" }));
  await userEvent.keyboard("{Escape}");
  expect(wallet.getAttribute("aria-expanded")).toBe("true");
});

it("keeps once-per-session choices in its menus: fleet work and details in the session menu, the interface under Appearance", async () => {
  const fleet = vi.fn();
  render(<ControlStrip profile={BUNDLED_PROFILES[0]} onApply={() => {}} onRestore={() => {}} runtime="Built-in · chat" workspace="dev · /workspace"
    connected pending={0} canStop={false} onStop={() => {}} fleetOpen={false} onFleet={fleet} details={<><dt>Tokens</dt><dd>9,566 accounted</dd></>} />);
  expect(screen.queryByRole("combobox", { name: "Interface" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Stop session" })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Session details" }));
  expect(screen.getByRole("region", { name: "Session details" }).textContent).toContain("9,566 accounted");
  await userEvent.click(screen.getByRole("button", { name: "Show mission and fleet work" }));
  expect(fleet).toHaveBeenCalledOnce();
  await userEvent.click(screen.getByRole("button", { name: "Appearance" }));
  expect(screen.getByRole("combobox", { name: "Interface" })).toBeTruthy();
});

