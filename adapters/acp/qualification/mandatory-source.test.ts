// Parent-reviewed complete fixed record; arbitrary module/source policy is refused.
// Run explicitly: node --test qualification/mandatory-source.test.ts
import assert from "node:assert/strict";
import { test } from "node:test";
import { claudeInitializationSchema } from "../runtime-admission.ts";

const module = { name: "cc-plugin-sec-default", path: "builtin", source: "cc-plugin-sec-default@builtin" };
const initialized = { claude_code_version: "2.1.302", permissionMode: "default", plugins: [module] };

test("fixed mandatory module admits its complete provenance record", () => {
  assert.deepEqual(claudeInitializationSchema.parse(initialized), initialized);
});
test("mandatory provenance refuses a changed source", () => {
  assert.equal(claudeInitializationSchema.safeParse({ ...initialized, plugins: [{ ...module, source: "cc-plugin-sec-default@local" }] }).success, false);
});
test("mandatory provenance refuses a missing source", () => {
  assert.equal(claudeInitializationSchema.safeParse({ ...initialized, plugins: [{ name: module.name, path: module.path }] }).success, false);
});
test("mandatory provenance refuses extra source metadata", () => {
  assert.equal(claudeInitializationSchema.safeParse({ ...initialized, plugins: [{ ...module, sourceMetadata: "unreviewed" }] }).success, false);
});
