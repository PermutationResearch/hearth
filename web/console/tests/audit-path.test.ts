import { expect, it } from "vitest";
import { detailText } from "../src/pages/AuditTable";
import { auditPath } from "../src/queries";

it("sends only the filters that are set, and the page cursor", () => {
  expect(auditPath("acme", {})).toBe("/api/v1/teams/acme/audit?limit=50");
  expect(auditPath("acme", { machine: " dev ", actor: "", outcome: "denied" }, 120, 20)).toBe(
    "/api/v1/teams/acme/audit?machine=dev&outcome=denied&before=120&limit=20",
  );
  expect(auditPath("acme", { actor: "a+b@example.test" })).toBe(
    "/api/v1/teams/acme/audit?actor=a%2Bb%40example.test&limit=50",
  );
});

it("shows a row's detail as short key: value text", () => {
  expect(detailText({ reason: "idle", idle_stop_minutes: 30 })).toBe("reason: idle, idle_stop_minutes: 30");
  expect(detailText(null)).toBe("");
});
