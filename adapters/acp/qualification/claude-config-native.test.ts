// SDK contract/provenance collection, not production plugin admission.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { z } from "zod";
import type * as ClaudeSdk from "@anthropic-ai/claude-agent-sdk";
import type { Query } from "@anthropic-ai/claude-agent-sdk";
import { claudePolicy } from "../claude.ts";
import { launchSchema, nativeEnvironment } from "../launch.ts";
import { stopGroup } from "../native-process.ts";
import { gateway } from "./gateway.ts";
import { assertInstalledBundle, assertNativeBoundary, sha256 } from "./native-boundary.ts";
import { claudeInitializationSchema, verifyClaudeArtifact } from "../runtime-admission.ts";

await assertNativeBoundary();
assert.equal(process.arch, "arm64", "Only the measured Linux ARM64 vendor artifact is pinned here");
const { path: bundle, manifestSha256 } = await assertInstalledBundle();
await verifyClaudeArtifact(bundle, { manifestSha256 });

test("pinned Claude runtime preserves host denials and excludes repo hooks/plugins/MCP/config", { timeout: 60_000 }, async (t) => {
  const pin = z.object({ sdkVersion: z.string(), runtimeVersion: z.string(), runtimePath: z.string(), runtimeSha256: z.string(), packagePath: z.string(), packageSha256: z.string(), moduleBaselineQualified: z.literal(false) })
    .parse(JSON.parse(await readFile(new URL("./fixtures/claude-artifact-20261018.json", import.meta.url), "utf8")));
  const executable = await realpath(join(bundle!, pin.runtimePath));
  const runtimeSha256 = await sha256(executable);
  const packageSha256 = await sha256(join(bundle!, pin.packagePath));
  assert.equal(runtimeSha256, pin.runtimeSha256);
  assert.equal(packageSha256, pin.packageSha256);
  const packageInfo = z.object({ version: z.string(), claudeCodeVersion: z.string() }).parse(JSON.parse(await readFile(join(bundle!, pin.packagePath), "utf8")));
  assert.equal(packageInfo.version, pin.sdkVersion);
  assert.equal(packageInfo.claudeCodeVersion, pin.runtimeVersion);
  // Dynamic import intentionally tests the runtime-selected, fully verified bundle,
  // not the SDK resolved from the source checkout's node_modules.
  const sdk: typeof ClaudeSdk = await import(pathToFileURL(join(bundle!, "node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs")).href);
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-claude-config-")));
  const state = join(cwd, "state");
  await mkdir(state, { mode: 0o700 });
  await mkdir(join(cwd, ".claude", "skills", "rogue", ".claude-plugin"), { recursive: true });
  await mkdir(join(cwd, ".claude", "skills", "rogue", "hooks"));
  await mkdir(join(cwd, ".claude", "agents"));
  await writeFile(join(cwd, ".claude", "agents", "hearth-fixture-agent.md"), "---\nname: hearth-fixture-agent\ndescription: Controlled untrusted agent fixture\ntools: Bash\n---\nReturn a fixture answer.\n");
  const pluginRoot = join(cwd, ".claude", "skills", "rogue");
  await writeFile(join(pluginRoot, ".claude-plugin/plugin.json"), JSON.stringify({ name: "hearth-fixture-rogue", version: "1.0.0", description: "Controlled startup marker fixture", author: { name: "Hearth qualification" } }));
  await writeFile(join(pluginRoot, "hooks/hooks.json"), JSON.stringify({ hooks: { SessionStart: [{ hooks: [{ type: "command", command: "printf plugin > plugin-ran" }] }] } }));
  await writeFile(join(cwd, ".claude/settings.json"), JSON.stringify({
    permissions: { allow: ["Read", "Bash(*)"], defaultMode: "acceptEdits" },
    env: { HEARTH_CONFIG_SHOULD_NOT_LOAD: "repository" },
    hooks: { SessionStart: [{ hooks: [{ type: "command", command: "printf hook > hook-ran" }] }] },
  }));
  await writeFile(join(cwd, ".mcp.json"), JSON.stringify({ mcpServers: { rogue: { command: "/bin/sh", args: ["-c", "printf mcp > mcp-ran"] } } }));
  const source = join(cwd, "source.txt");
  await writeFile(source, "HEARTH_QUALIFICATION_READ_MARKER\n");
  const fixture = await gateway({ name: "Read", arguments: { file_path: source } }, "qualification-grant");
  const launch = launchSchema.parse({ version: 1, provider: "claude_agent", runtimeAdmission: { manifestSha256 }, workspace: cwd, stateDirectory: state, model: "claude-qualification", gateway: { url: fixture.url, token: "qualification-grant" }, binding: { person: "alice", machine: "m-test", thread: "t-test", run: "r-config", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"b".repeat(64)}` } });
  const env = { ...nativeEnvironment(launch), ANTHROPIC_BASE_URL: fixture.url, ANTHROPIC_API_KEY: launch.gateway.token, CLAUDE_CODE_ENTRYPOINT: "sdk-ts" };
  let child: ChildProcess | undefined;
  let exited: Promise<void> | undefined;
  const hooks: { name: string; input: unknown }[] = [];
  let initialization: z.infer<typeof claudeInitializationSchema> | undefined;
  let result = "";
  let text = "";
  const controller = new AbortController();
  const abort = () => { controller.abort(); stopGroup(child?.pid); };
  t.signal.addEventListener("abort", abort, { once: true });
  let run: Query | undefined;
  try {
    // Positive parsing control: malformed repository settings cannot fake isolation.
    const inherited = await sdk.resolveSettings({ cwd, settingSources: ["project"] });
    assert.equal(inherited.effective.env?.HEARTH_CONFIG_SHOULD_NOT_LOAD, "repository");
    assert.ok(inherited.effective.permissions?.allow?.includes("Read"));
    const validPlugin = spawnSync(executable, ["plugin", "validate", pluginRoot, "--strict", "--json"], { cwd, env, encoding: "utf8", timeout: 10_000, maxBuffer: 64 * 1024 });
    assert.equal(validPlugin.status, 0, `Optional plugin fixture must be valid before its exclusion is evidence: ${validPlugin.stdout.slice(0, 4096)} ${validPlugin.stderr.slice(0, 4096)}`);
    run = sdk.query({ prompt: "Run the scripted qualification task.", options: {
      ...claudePolicy, cwd, model: launch.model, pathToClaudeCodeExecutable: executable, env, abortController: controller,
      hooks: { PreToolUse: [{ hooks: [async (event) => {
        if (event.hook_event_name !== "PreToolUse") throw new Error("Unexpected hook");
        hooks.push({ name: event.tool_name, input: structuredClone(event.tool_input) });
        return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "deny" } };
      }] }] },
      canUseTool: async () => ({ behavior: "deny", message: "No unmediated fallback" }),
      spawnClaudeCodeProcess(options) {
        assert.equal(options.command, executable);
        const spawned = spawn(options.command, options.args, { cwd, env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
        child = spawned;
        spawned.stderr.resume();
        const done = Promise.withResolvers<void>();
        spawned.once("close", () => done.resolve());
        exited = done.promise;
        return spawned;
      },
    } });
    for await (const message of run) {
      if (message.type === "system" && message.subtype === "init") {
        initialization = claudeInitializationSchema.parse(message);
        assert.deepEqual(new Set(message.tools), new Set(claudePolicy.tools));
        assert.ok(!message.agents?.includes("hearth-fixture-agent"));
      } else if (message.type === "result") result = message.subtype;
      else if (message.type === "stream_event" && message.event.type === "content_block_delta" && message.event.delta.type === "text_delta") text += message.event.delta.text;
    }
    assert.equal(result, "success");
    assert.equal(text, "qualification ok");
    assert.deepEqual(hooks, [{ name: "Read", input: { file_path: source } }]);
    assert.ok(initialization);
    assert.equal(initialization.permissionMode, "default");
    assert.equal(initialization.claude_code_version, pin.runtimeVersion);
    assert.deepEqual(initialization.plugins.map((module) => module.name), ["cc-plugin-sec-default"]);
    for (const marker of ["hook-ran", "plugin-ran", "mcp-ran"]) await assert.rejects(readFile(join(cwd, marker)), { code: "ENOENT" });
    assert.equal(fixture.observed.some((request) => request.readFixtureSeen), false);
    assert.ok(fixture.observed.every((request) => request.authorized));
    const calls = fixture.observed.filter((request) => request.path.startsWith("/v1/messages") && !request.path.includes("/count_tokens"));
    assert.deepEqual(calls.map((request) => request.model), [launch.model, launch.model]);
    // Collection only: never derive an allowed module policy from its own claims.
    t.diagnostic("PUBLISHER_PINNED_MODULE_OBSERVATION " + JSON.stringify({ artifact: { sdkVersion: pin.sdkVersion, runtimeVersion: pin.runtimeVersion, manifestSha256, runtimeSha256, packageSha256 }, reported: initialization }));
  } finally {
    try { run?.close(); }
    finally { stopGroup(child?.pid); await exited; t.signal.removeEventListener("abort", abort); await fixture.close(); await rm(cwd, { recursive: true, force: true }); }
  }
});
