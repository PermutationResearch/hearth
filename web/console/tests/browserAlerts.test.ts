import { afterEach, expect, it, vi } from "vitest";
import { alertsOn, setAlertsOn } from "../src/browserAlerts";

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); localStorage.removeItem("hearth.alerts"); });

it("uses the live preference when storage is unavailable", () => {
  vi.stubGlobal("Notification", { permission: "granted" });
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("storage unavailable"); });
  setAlertsOn(true);
  expect(alertsOn()).toBe(true);
  setAlertsOn(false);
  expect(alertsOn()).toBe(false);
});
