import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { Readable, Writable } from "node:stream";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { client, MessageTooLargeError, ndJsonStream, PROTOCOL_VERSION } from "@agentclientprotocol/sdk";
import type { ClientConnection, RequestPermissionRequest, RequestPermissionResponse, SessionNotification } from "@agentclientprotocol/sdk";

async function withPeer(
  signal: AbortSignal,
  decide: (request: RequestPermissionRequest) => Promise<RequestPermissionResponse>,
  check: (connection: ClientConnection, cwd: string, updates: SessionNotification[]) => Promise<void>,
): Promise<void> {
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-acp-peer-")));
  const child = spawn(process.execPath, [fileURLToPath(new URL("./synthetic-agent.ts", import.meta.url))], {
    cwd, env: { HOME: cwd, PATH: dirname(process.execPath) }, stdio: ["pipe", "pipe", "pipe"],
  });
  const exited = once(child, "close");
  let diagnostics = "";
  child.stderr.on("data", (data: Buffer) => { diagnostics = (diagnostics + data.toString()).slice(-4096); });
  const abort = () => { child.kill("SIGKILL"); };
  signal.addEventListener("abort", abort, { once: true });
  const updates: SessionNotification[] = [];
  const app = client({ name: "hearth-qualification" })
    .onRequest("session/request_permission", ({ params }) => decide(params))
    .onNotification("session/update", ({ params }) => { updates.push(params); });
  const connection = app.connect(ndJsonStream(
    Writable.toWeb(child.stdin), Readable.toWeb(child.stdout) as ReadableStream<Uint8Array>, { maxMessageBytes: 64 * 1024 },
  ));
  try {
    await check(connection, cwd, updates);
  } catch (error) {
    throw new Error(`Qualification peer failed; stderr=${diagnostics}`, { cause: error });
  } finally {
    connection.close();
    child.kill("SIGTERM");
    await exited;
    signal.removeEventListener("abort", abort);
    await rm(cwd, { recursive: true, force: true });
  }
}

for (const decision of ["allow", "deny", "unknown"] as const) {
  test(`duplex prompt ${decision}: observe the actual artifact, not just stopReason`, { timeout: 15_000 }, async (t) => {
    await withPeer(t.signal, async (request) => {
      assert.equal(request.toolCall.kind, "edit");
      assert.deepEqual(request.toolCall.rawInput, { path: "artifact.txt", content: "qualified\n" });
      assert.deepEqual(request.options.map((option) => option.kind), ["allow_once", "reject_once"]);
      return { outcome: { outcome: "selected", optionId: decision } };
    }, async ({ agent }, cwd, updates) => {
      const init = await agent.request("initialize", { protocolVersion: PROTOCOL_VERSION, clientCapabilities: {} });
      assert.equal(init.protocolVersion, 1);
      assert.equal(init.agentCapabilities?.loadSession, false);
      const session = await agent.request("session/new", { cwd, mcpServers: [] });
      const result = await agent.request("session/prompt", { sessionId: session.sessionId, prompt: [{ type: "text", text: "write" }] });
      assert.equal(result.stopReason, "end_turn");
      assert.deepEqual(updates.map((event) => event.update), [
        { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Awaiting permission" } },
      ]);
      if (decision === "allow") assert.equal(await readFile(join(cwd, "artifact.txt"), "utf8"), "qualified\n");
      else await assert.rejects(readFile(join(cwd, "artifact.txt")), { code: "ENOENT" });
      await assert.rejects(agent.request("session/load", { sessionId: session.sessionId, cwd, mcpServers: [] }), { code: -32601 });
      await assert.rejects(agent.request("hearth/unknown", {}), { code: -32601 });
      await assert.rejects(agent.request("session/prompt", { sessionId: "other", prompt: [{ type: "text", text: "write" }] }), { code: -32602 });
    });
  });
}

test("cancellation while permission is pending rejects a late allow", { timeout: 15_000 }, async (t) => {
  let arrived!: () => void;
  const permissionArrived = new Promise<void>((resolve) => { arrived = resolve; });
  let release!: (response: RequestPermissionResponse) => void;
  await withPeer(t.signal, async () => {
    arrived();
    return new Promise<RequestPermissionResponse>((resolve) => { release = resolve; });
  }, async ({ agent }, cwd) => {
    await agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    const { sessionId } = await agent.request("session/new", { cwd, mcpServers: [] });
    const pending = agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "write" }] });
    // Attach an observer immediately; cleanup closing the peer must not leak a rejection.
    void pending.catch(() => {});
    await permissionArrived;
    await agent.notify("session/cancel", { sessionId });
    // Ordered stdio: this response establishes that the preceding cancel was consumed.
    await assert.rejects(agent.request("session/new", { cwd, mcpServers: [] }), { code: -32602 });
    release({ outcome: { outcome: "selected", optionId: "allow" } });
    assert.equal((await pending).stopReason, "cancelled");
    await assert.rejects(readFile(join(cwd, "artifact.txt")), { code: "ENOENT" });
  });
});

test("SDK framing refuses an oversized peer message before dispatch", async () => {
  const input = new ReadableStream<Uint8Array>({ start(controller) {
    controller.enqueue(new TextEncoder().encode(JSON.stringify({ jsonrpc: "2.0", method: "notification", params: "x".repeat(256) }) + "\n"));
    controller.close();
  } });
  const output = new WritableStream<Uint8Array>({ write() { throw new Error("Oversized messages must not generate a response"); } });
  const reader = ndJsonStream(output, input, { maxMessageBytes: 128 }).readable.getReader();
  try {
    await assert.rejects(reader.read(), MessageTooLargeError);
  } finally {
    reader.releaseLock();
  }
});
