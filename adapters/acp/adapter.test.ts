import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { client } from "@agentclientprotocol/sdk";
import type { SessionNotification } from "@agentclientprotocol/sdk";
import { createAdapter } from "./adapter.ts";
import type { Backend, TurnContext } from "./backend.ts";
import { launchSchema } from "./launch.ts";

const binding = { person: "alice", machine: "m-one", thread: "t-one", run: "r-one", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"a".repeat(64)}` };
function launch(workspace: string) {
  return launchSchema.parse({ version: 1, provider: "codex", binding, workspace, stateDirectory: join(workspace, "state"), model: "managed", gateway: { url: "http://127.0.0.1:9999", token: "test-grant" } });
}
for (const decision of ["allow", "deny", "unknown", "late-allow"] as const) {
  test(`shared ACP ${decision} observes artifact and bound approval`, { timeout: 10_000 }, async (t) => {
    const cwd = await mkdtemp(join(tmpdir(), "hearth-adapter-"));
    const artifact = join(cwd, "artifact");
    let started = false;
    let stopped = false;
    const permissionSeen = Promise.withResolvers<void>();
    const reply = Promise.withResolvers<"allow" | "deny">();
    const backend: Backend = {
      async start() { started = true; },
      async prompt(_text: string, context: TurnContext) {
        const permitted = await context.permission("native-1", "Write artifact", "edit", { path: artifact, content: "verified" });
        if (permitted) await writeFile(artifact, "verified", { flag: "wx" });
        await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: permitted ? "wrote artifact" : "denied" } });
        return "end_turn";
      },
      async close() { stopped = true; },
    };
    const updates: SessionNotification[] = [];
    const app = client().onRequest("session/request_permission", async ({ params }) => {
      assert.deepEqual(params._meta?.hearth, binding);
      assert.deepEqual(params.toolCall.rawInput, { path: artifact, content: "verified" });
      assert.deepEqual(params.options.map((o) => o.kind), ["allow_once", "reject_once"]);
      permissionSeen.resolve();
      const selected = decision === "late-allow" ? await reply.promise : decision;
      return { outcome: { outcome: "selected", optionId: selected } };
    }).onNotification("session/update", ({ params }) => { updates.push(params); });
    const adapter = createAdapter(launch(cwd), backend);
    const connection = app.connect(adapter.app);
    const close = () => connection.close();
    t.signal.addEventListener("abort", close, { once: true });
    try {
      const initialized = await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
      assert.equal(initialized.agentCapabilities?.loadSession, false);
      await assert.rejects(connection.agent.request("session/new", { cwd, mcpServers: [{ type: "http", name: "bad", url: "http://localhost", headers: [] }] }));
      assert.equal(started, false);
      const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
      await assert.rejects(connection.agent.request("session/prompt", { sessionId: "wrong", prompt: [{ type: "text", text: "write" }] }));
      await assert.rejects(connection.agent.request("session/load", { sessionId, cwd, mcpServers: [] }), { code: -32601 });
      const pending = connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "write" }] });
      void pending.catch(() => {});
      await permissionSeen.promise;
      if (decision === "late-allow") {
        await connection.agent.notify("session/cancel", { sessionId });
        await assert.rejects(connection.agent.request("session/new", { cwd, mcpServers: [] }));
        reply.resolve("allow");
      }
      assert.equal((await pending).stopReason, decision === "late-allow" ? "cancelled" : "end_turn");
      if (decision === "allow") assert.equal(await readFile(artifact, "utf8"), "verified");
      else await assert.rejects(readFile(artifact), { code: "ENOENT" });
      if (decision !== "late-allow") assert.ok(updates.some((u) => u.update.sessionUpdate === "agent_message_chunk" && u.update.content.type === "text" && u.update.content.text === (decision === "allow" ? "wrote artifact" : "denied")));
    } finally {
      connection.close();
      await adapter.close();
      assert.equal(stopped, true);
      t.signal.removeEventListener("abort", close);
      await rm(cwd, { recursive: true, force: true });
    }
  });
}

test("launch rejects inherited authority and credential-bearing or non-local routes", () => {
  const valid = launch("/home/alice/project");
  for (const url of ["https://api.openai.com", "http://user:secret@127.0.0.1:123", "http://127.0.0.1:123/#secret"]) {
    assert.equal(launchSchema.safeParse({ ...valid, gateway: { url, token: "grant" } }).success, false);
  }
  assert.equal(launchSchema.safeParse({ ...valid, command: "/bin/sh" }).success, false);
  for (const key of ["plugins", "mcpServers", "env", "permissionMode", "resume", "checkpoint"]) {
    assert.equal(launchSchema.safeParse({ ...valid, [key]: {} }).success, false);
  }
  assert.equal(launchSchema.safeParse({ ...valid, binding: { ...binding, epoch: 0 } }).success, false);
});

test("native end-turn cannot leave an executable late approval", { timeout: 10_000 }, async () => {
  const cwd = await mkdtemp(join(tmpdir(), "hearth-late-native-"));
  const arrived = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  let effect: Promise<void> | undefined;
  const artifact = join(cwd, "artifact");
  const backend: Backend = {
    async start() {},
    async close() {},
    async prompt(_text, context) {
      effect = context.permission("late", "Write", "edit", { path: artifact }).then(async (allowed) => { if (allowed) await writeFile(artifact, "bad"); });
      await arrived.promise;
      return "end_turn";
    },
  };
  const adapter = createAdapter(launch(cwd), backend);
  const connection = client().onRequest("session/request_permission", async () => {
    arrived.resolve();
    await release.promise;
    return { outcome: { outcome: "selected", optionId: "allow" } };
  }).connect(adapter.app);
  try {
    await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
    assert.equal((await connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "write" }] })).stopReason, "end_turn");
    release.resolve();
    await effect;
    await assert.rejects(readFile(artifact), { code: "ENOENT" });
  } finally { release.resolve(); connection.close(); await adapter.close(); await rm(cwd, { recursive: true, force: true }); }
});

test("reused native tool IDs in later turns cannot overwrite earlier tool history", { timeout: 10_000 }, async () => {
  const cwd = await mkdtemp(join(tmpdir(), "hearth-tool-turns-"));
  let turn = 0;
  const updates: SessionNotification[] = [];
  const backend: Backend = {
    async start() {}, async close() {},
    async prompt(_text, context) {
      const path = join(cwd, `artifact-${++turn}`);
      if (await context.permission("native-reused", "Write", "edit", { path })) await writeFile(path, "verified");
      await context.update({ sessionUpdate: "tool_call_update", toolCallId: "native-reused", status: "completed" });
      return "end_turn";
    },
  };
  const adapter = createAdapter(launch(cwd), backend);
  const connection = client().onRequest("session/request_permission", () => ({ outcome: { outcome: "selected", optionId: "allow" } }))
    .onNotification("session/update", ({ params }) => { updates.push(params); }).connect(adapter.app);
  try {
    await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
    for (let index = 0; index < 2; index++) await connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "write" }] });
    const starts = updates.flatMap(({ update }) => update.sessionUpdate === "tool_call" ? [update.toolCallId] : []);
    const completed = updates.flatMap(({ update }) => update.sessionUpdate === "tool_call_update" && update.status === "completed" ? [update.toolCallId] : []);
    assert.equal(new Set(starts).size, 2);
    assert.deepEqual(completed, starts);
    assert.equal(await readFile(join(cwd, "artifact-1"), "utf8"), "verified");
    assert.equal(await readFile(join(cwd, "artifact-2"), "utf8"), "verified");
  } finally { connection.close(); await adapter.close(); await rm(cwd, { recursive: true, force: true }); }
});

test("disconnect fences a pending decision and drops a late native final", { timeout: 10_000 }, async () => {
  const cwd = await mkdtemp(join(tmpdir(), "hearth-disconnect-"));
  const artifact = join(cwd, "artifact");
  const arrived = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  const finished = Promise.withResolvers<void>();
  const updates: SessionNotification[] = [];
  const backend: Backend = {
    async start() {}, async close() {},
    async prompt(_text, context) {
      try {
        if (await context.permission("pending", "Write", "edit", { path: artifact })) await writeFile(artifact, "bad");
        await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: "late final must be discarded" } });
        return "end_turn";
      } finally { finished.resolve(); }
    },
  };
  const adapter = createAdapter(launch(cwd), backend);
  const connection = client().onRequest("session/request_permission", async () => {
    arrived.resolve();
    await release.promise;
    return { outcome: { outcome: "selected", optionId: "allow" } };
  }).onNotification("session/update", ({ params }) => { updates.push(params); }).connect(adapter.app);
  try {
    await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
    const pending = connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "write" }] });
    void pending.catch(() => {});
    await arrived.promise;
    connection.close();
    await adapter.close();
    release.resolve();
    await finished.promise;
    await assert.rejects(pending);
    await assert.rejects(readFile(artifact), { code: "ENOENT" });
    assert.equal(updates.some(({ update }) => update.sessionUpdate === "agent_message_chunk"), false);
  } finally { release.resolve(); connection.close(); await adapter.close(); await rm(cwd, { recursive: true, force: true }); }
});

test("uncertain native effect is not replayed or converted into resumable success", { timeout: 10_000 }, async () => {
  const cwd = await mkdtemp(join(tmpdir(), "hearth-uncertain-"));
  const artifact = join(cwd, "effect");
  const backend: Backend = {
    async start() {}, async close() {},
    async prompt() {
      await writeFile(artifact, "effect\n", { flag: "a" });
      throw new Error("Native acknowledgement lost after effect");
    },
  };
  const adapter = createAdapter(launch(cwd), backend);
  const connection = client().connect(adapter.app);
  try {
    const init = await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    assert.equal(init.agentCapabilities?.loadSession, false);
    const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
    await assert.rejects(connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "execute once" }] }), { code: -32603 });
    await assert.rejects(connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "retry" }] }), { code: -32602 });
    await assert.rejects(connection.agent.request("session/load", { sessionId, cwd, mcpServers: [] }), { code: -32601 });
    await assert.rejects(connection.agent.request("hearth/checkpoint", { sessionId }), { code: -32601 });
    assert.equal(await readFile(artifact, "utf8"), "effect\n");
  } finally { connection.close(); await adapter.close(); await rm(cwd, { recursive: true, force: true }); }
});

test("Claude launch requires an independent strict runtime admission pin", () => {
  const valid = { ...launch("/home/alice/project"), provider: "claude_agent" };
  assert.equal(launchSchema.safeParse(valid).success, false);
  assert.equal(launchSchema.safeParse({ ...valid, runtimeAdmission: { manifestSha256: "a".repeat(64) } }).success, true);
  for (const runtimeAdmission of [{}, { manifestSha256: "bad" }, { manifestSha256: "a".repeat(64), modules: [] }, { manifestSha256: "a".repeat(64), runtimeSha256: "b".repeat(64) }]) {
    assert.equal(launchSchema.safeParse({ ...valid, runtimeAdmission }).success, false);
  }
});
