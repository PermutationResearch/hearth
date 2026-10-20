import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { inventory, verifyBundle } from "./bundle.ts";
import { claudeArtifactSchema, claudeInitializationSchema, verifyClaudeArtifact } from "./runtime-admission.ts";

const artifact = { platform: "linux", architecture: "arm64", sdkVersion: "0.3.302", runtimeVersion: "2.1.302", runtimeSha256: "2bd4f4e5ed5cb09955b490098f745321cb5491e7ea8c752ba1e3bb010cdadb10", packageSha256: "1f4a8eea732e9678f25f94fc7660888c9b6a58d7323bfc50bc4a84c5cda7e850" };
const initialized = { claude_code_version: "2.1.302", permissionMode: "default", plugins: [{ name: "cc-plugin-sec-default", path: "builtin", source: "cc-plugin-sec-default@builtin" }] };

test("publisher qualification admits only the fixed artifact and embedded module", () => {
  assert.deepEqual(claudeArtifactSchema.parse(artifact), artifact);
  assert.deepEqual(claudeInitializationSchema.parse(initialized), initialized);
});
for (const defect of ["missing", "extra", "substituted", "unknown", "module-version", "runtime-version", "permission-mode"] as const) {
  test(`Claude initialization refuses ${defect} mandatory security policy`, () => {
    const init = structuredClone(initialized);
    if (defect === "missing") init.plugins = [];
    else if (defect === "extra") init.plugins.push({ name: "optional", path: "/workspace/plugin", source: "optional@local" });
    else if (defect === "substituted") init.plugins[0].path = "/workspace/cc-plugin-sec-default";
    else if (defect === "unknown") init.plugins[0].name = "unknown";
    else if (defect === "module-version") Object.assign(init.plugins[0], { version: "unknown" });
    else if (defect === "runtime-version") init.claude_code_version = "2.1.999";
    else init.permissionMode = "acceptEdits";
    assert.equal(claudeInitializationSchema.safeParse(init).success, false);
  });
}
for (const key of ["platform", "architecture", "sdkVersion", "runtimeVersion", "runtimeSha256", "packageSha256"] as const) {
  test(`publisher qualification refuses substituted ${key}`, () => {
    assert.equal(claudeArtifactSchema.safeParse({ ...artifact, [key]: "unqualified" }).success, false);
  });
}

test("a consistent root-pinned bundle cannot substitute publisher runtime bytes", async () => {
  const root = await mkdtemp(join(tmpdir(), "hearth-claude-provenance-"));
  try {
    const sdk = join(root, "node_modules/@anthropic-ai/claude-agent-sdk");
    const native = join(root, "node_modules/@anthropic-ai/claude-agent-sdk-linux-arm64");
    await mkdir(sdk, { recursive: true });
    await mkdir(native, { recursive: true });
    await writeFile(join(sdk, "package.json"), JSON.stringify({ version: "0.3.302", claudeCodeVersion: "2.1.302" }));
    await writeFile(join(native, "claude"), "substituted publisher binary");
    const manifest = JSON.stringify({ version: 2, platform: "linux", architecture: "arm64", versions: { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" }, productionAvailable: false, requirements: [], files: await inventory(root) });
    await writeFile(join(root, "manifest.json"), manifest);
    const manifestSha256 = createHash("sha256").update(manifest).digest("hex");
    await verifyBundle(root, manifestSha256);
    await assert.rejects(verifyClaudeArtifact(root, { manifestSha256 }));
  } finally { await rm(root, { recursive: true, force: true }); }
});
