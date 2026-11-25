import assert from "node:assert/strict";
import childProcess from "node:child_process";
import type { SpawnOptions } from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import { mkdtemp, readFile, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import type { TestContext } from "node:test";
import { CodexBackend } from "./codex.ts";
import { launchSchema } from "./launch.ts";
import type { TurnContext } from "./backend.ts";

// Exercise the real backend and NativeProcess against a scripted local child.
// Redirect exactly its vendor spawn; no vendor executable is ever invoked.
async function withPeer(t: TestContext, scenario: string, check: (backend: CodexBackend, cwd: string, context: TurnContext, permissions: unknown[], close: () => Promise<void>) => Promise<void>, refuseStart = false) {
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-codex-correlation-")));
  const vendor = fileURLToPath(new URL("./node_modules/@openai/codex/bin/codex.js", import.meta.url));
  const peer = fileURLToPath(new URL("./qualification/codex-peer.ts", import.meta.url));
  const originalSpawn = childProcess.spawn;
  const redirect = ((command: string, ...parameters: unknown[]) => {
    const args = parameters[0];
    assert.ok(command === process.execPath && Array.isArray(args) && args[0] === vendor, "Only the exact scripted vendor spawn is allowed");
    return originalSpawn(process.execPath, [peer, scenario, cwd, ...args.slice(1)], parameters[1] as SpawnOptions);
  }) as typeof childProcess.spawn;
  const mocked = t.mock.method(childProcess, "spawn", redirect);
  syncBuiltinESMExports();
  const launch = launchSchema.parse({ version: 1, provider: "codex", workspace: cwd, stateDirectory: join(cwd, "state"), model: "scripted-model", gateway: { url: "http://127.0.0.1:1", token: "synthetic-no-provider-grant" }, binding: { person: "alice", machine: "machine-test", thread: "thread-test", run: "run-test", epoch: 1, modelRoute: "scripted-route", policyDigest: `sha256:${"b".repeat(64)}` } });
  const backend = new CodexBackend(launch);
  let closing: Promise<void> | undefined;
  const close = () => closing ??= backend.close();
  const controller = new AbortController();
  const abort = () => controller.abort();
  t.signal.addEventListener("abort", abort, { once: true });
  const permissions: unknown[] = [];
  const context: TurnContext = {
    signal: controller.signal,
    async update() {},
    async permission(id, _title, kind, input) { permissions.push({ id, kind, input }); return true; },
  };
  try {
    if (refuseStart) await assert.rejects(backend.start());
    else await backend.start();
    await check(backend, cwd, context, permissions, close);
  } finally {
    try { await close(); }
    finally { t.signal.removeEventListener("abort", abort); mocked.mock.restore(); syncBuiltinESMExports(); await rm(cwd, { recursive: true, force: true }); }
  }
}

// The vendor's own MCP approval is not a Hearth decision, so Codex must not
// start any MCP server, including one from a repository's .codex/config.toml.
test("Codex thread/start replaces every configured MCP server with an empty set", { timeout: 5000 }, async (t) => {
  await withPeer(t, "record-start", async (_backend, cwd) => {
    const start = JSON.parse(await readFile(join(cwd, "thread-start.json"), "utf8"));
    assert.deepEqual(start.config?.mcp_servers, {}, "thread/start must send config.mcp_servers = {}");
  });
});

// Codex retries a failing call inside each stream attempt, and every command
// inherits Codex's environment. Hearth must bound the first and keep its
// gateway grant out of the second. qualification/codex-limits-native.test.ts
// checks that the pinned Codex honors both.
test("Codex launch caps gateway retries and keeps the gateway grant out of commands", { timeout: 5000 }, async (t) => {
  await withPeer(t, "record-start", async (_backend, cwd) => {
    const args: string[] = JSON.parse(await readFile(join(cwd, "launch-args.json"), "utf8"));
    const overrides = args.filter((_value, index) => args[index - 1] === "-c");
    const provider = overrides.find((value) => value.startsWith("model_providers.hearth="));
    assert.ok(provider, "the launch must configure the Hearth provider");
    const field = (name: string) => provider.match(new RegExp(`[{,]${name}=([^,}]+)`))?.[1];
    // An unset field takes Codex's default (4 request retries, 5 stream retries).
    const calls = (1 + Number(field("request_max_retries") ?? 4)) * (1 + Number(field("stream_max_retries") ?? 5));
    assert.ok(calls <= 3, `one failing step may reach the gateway at most 3 times, not ${calls}`);
    const grant: string = JSON.parse(field("env_key") ?? '""');
    const excluded = overrides.find((value) => value.startsWith("shell_environment_policy.exclude="));
    const names: string[] = excluded ? JSON.parse(excluded.slice(excluded.indexOf("=") + 1)) : [];
    assert.ok(grant && names.includes(grant), `commands must not inherit ${grant}`);
  });
});

for (const scenario of ["early-approval", "file-approval", "known-telemetry", "retrying-error", "startup-config-warning", "startup-remote-disabled"]) {
  test(`Codex ${scenario} preserves the exact current-turn approval and owned effect`, { timeout: 5000 }, async (t) => {
    await withPeer(t, scenario, async (backend, cwd, context, permissions) => {
      assert.equal(await backend.prompt("Run the owned scripted effect", context), "end_turn");
      assert.deepEqual(permissions, [{ id: "owned-command", kind: scenario === "file-approval" ? "edit" : "execute", input: { threadId: "thread-live", turnId: "turn-1", itemId: "owned-command", command: "scripted-owned-effect", cwd } }]);
      assert.equal(await readFile(join(cwd, "effects"), "utf8"), "turn-1\n");
    });
  });
}

for (const status of ["connecting", "connected", "errored"]) {
  test(`Codex remote-control ${status} cannot admit a native session`, { timeout: 5000 }, async (t) => {
    await withPeer(t, `startup-remote-${status}`, async (_backend, cwd, _context, permissions, close) => {
      await close();
      assert.deepEqual(permissions, []);
      await assert.rejects(readFile(join(cwd, "effects")), { code: "ENOENT" });
    }, true);
  });
}

for (const scenario of ["stale-approval", "start-error", "foreign-thread", "foreign-error", "unknown-notification","unsupported-item:mcpToolCall", "unsupported-item:dynamicToolCall", "unsupported-item:collabAgentToolCall", "unsupported-item:fixtureUnknownExecution"]) {
  test(`Codex ${scenario} cannot obtain approval, execute or report successful completion`, { timeout: 5000 }, async (t) => {
    await withPeer(t, scenario, async (backend, cwd, context, permissions, close) => {
      await assert.rejects(backend.prompt("Refuse the mismatched or unsupported effect", context));
      await close();
      assert.deepEqual(permissions, []);
      await assert.rejects(readFile(join(cwd, "effects")), { code: "ENOENT" });
    });
  });
}

// A failed model call ends its turn only: the next turn runs in the same
// native session instead of a killed one.
test("a final Codex error fails its turn and leaves the native session usable", { timeout: 5000 }, async (t) => {
  await withPeer(t, "final-error", async (backend, cwd, context, permissions) => {
    await assert.rejects(backend.prompt("The model call fails", context), { message: "Native turn failed" });
    assert.equal(await backend.prompt("The next turn runs", context), "end_turn");
    assert.equal(permissions.length, 1);
    assert.equal(await readFile(join(cwd, "effects"), "utf8"), "turn-2\n");
  });
});

test("a completed prior turn cannot complete a new turn before its start response", { timeout: 5000 }, async (t) => {
  await withPeer(t, "stale-completion", async (backend, cwd, context, permissions, close) => {
    assert.equal(await backend.prompt("First owned effect", context), "end_turn");
    await assert.rejects(backend.prompt("A different turn must not reuse completion", context));
    await close();
    assert.equal(permissions.length, 1);
    assert.equal(await readFile(join(cwd, "effects"), "utf8"), "turn-1\n");
  });
});
