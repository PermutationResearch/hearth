import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { HarnessLayout } from "../src/harness/layout";
import { BUNDLED_PROFILES, exportProfile, parseProfile, resolveProfile } from "../src/harness/profile";
import { ProfileEditor } from "../src/harness/ProfileEditor";

afterEach(cleanup);

it("round-trips every layout and rejects runtime authority in imported JSON", () => {
  for (const profile of BUNDLED_PROFILES) expect(parseProfile(JSON.parse(exportProfile(profile)))).toEqual(profile);
  expect(() => parseProfile({ ...BUNDLED_PROFILES[0], provider: "codex", spendLimit: "unlimited" })).toThrow();
  expect(() => parseProfile({ ...BUNDLED_PROFILES[0], layout: { kind: "column", children: [{ kind: "slot", slot: "composer" }] } })).toThrow("conversation");
  expect(() => parseProfile({ ...BUNDLED_PROFILES[0], layout: { kind: "tabs", children: [{ kind: "slot", slot: "composer" }, { kind: "slot", slot: "conversation" }] } })).toThrow();
  expect(resolveProfile({ schemaVersion: 2 })).toEqual(BUNDLED_PROFILES[0]);
});

it("moves slots between profiles without losing the mounted draft and scroll elements", async () => {
  function Workspace() {
    const [profile, setProfile] = useState(BUNDLED_PROFILES[0]);
    return <><select aria-label="Interface" onChange={e => setProfile(BUNDLED_PROFILES.find(p => p.id === e.target.value)!)}>
      {BUNDLED_PROFILES.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}</select>
      <HarnessLayout profile={profile} slots={{
        conversation: <div role="region" aria-label="Live conversation">Streaming response</div>,
        composer: <textarea aria-label="Unsent draft" defaultValue="" />,
        artifacts: <p>Recorded report</p>,
      }} /></>;
  }
  render(<Workspace />);
  const box = screen.getByRole("textbox", { name: "Unsent draft" });
  const conversation = screen.getByRole("region", { name: "Live conversation" });
  await userEvent.type(box, "Keep this work");
  for (const profile of BUNDLED_PROFILES.slice(1)) {
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Interface" }), profile.id);
    expect(screen.getByRole("textbox", { name: "Unsent draft" })).toBe(box);
    expect(box).toHaveProperty("value", "Keep this work");
    expect(screen.getByRole("region", { name: "Live conversation" })).toBe(conversation);
  }
});

it("previews and exports configuration without invoking execution callbacks", async () => {
  const apply = vi.fn();
  const describe = vi.fn();
  render(<ProfileEditor open onClose={() => {}} profile={BUNDLED_PROFILES[0]} onApply={apply} onDescribeWorkspace={describe} />);
  const editor = screen.getByRole("textbox", { name: "Profile JSON" });
  const custom = { ...BUNDLED_PROFILES[3], id: "review-desk", name: "Review desk" };
  await userEvent.clear(editor);
  await userEvent.click(editor);
  await userEvent.paste(exportProfile(custom));
  await userEvent.click(screen.getByRole("button", { name: "Preview JSON" }));
  expect(apply).not.toHaveBeenCalled();
  expect(describe).not.toHaveBeenCalled();
  const link = screen.getByRole("link", { name: "Export profile" });
  expect(decodeURIComponent(link.getAttribute("href")!.split(",")[1])).toContain('"review-desk"');
  await userEvent.click(screen.getByRole("button", { name: "Apply profile" }));
  expect(apply).toHaveBeenCalledWith(custom);
});

it("opens and closes an optional drawer without remounting the required conversation", async () => {
  const profile = parseProfile({ ...BUNDLED_PROFILES[0], layout: { kind: "row", children: [
    BUNDLED_PROFILES[0].layout,
    { kind: "drawer", children: [{ kind: "slot", slot: "artifacts" }] },
  ] } });
  render(<HarnessLayout profile={profile} slots={{ conversation: <p>Live thread</p>, composer: <textarea aria-label="Draft" />, artifacts: <p>Recorded report</p> }} />);
  const thread = screen.getByText("Live thread");
  const toggle = screen.getByRole("button", { name: "Open Artifacts" });
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByRole("tablist")).toBeNull();
  await userEvent.click(toggle);
  expect(screen.getByRole("button", { name: "Close Artifacts" }).getAttribute("aria-expanded")).toBe("true");
  expect(screen.getByText("Recorded report").closest("[hidden]")).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Close Artifacts" }));
  expect(screen.getByText("Recorded report").closest("[hidden]")).toBeTruthy();
  expect(screen.getByText("Live thread")).toBe(thread);
});
