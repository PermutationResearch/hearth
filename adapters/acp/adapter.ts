import { agent, PROTOCOL_VERSION, RequestError } from "@agentclientprotocol/sdk";
import { randomUUID } from "node:crypto";
import type { Backend } from "./backend.ts";
import type { Launch } from "./launch.ts";

export function createAdapter(launch: Launch, backend: Backend) {
  const app = agent({ name: "hearth-owned-adapter" });
  let initialized = false;
  let session: string | undefined;
  let active: AbortController | undefined;
  let turnSequence = 0;
  let closed = false;
  let closing: Promise<void> | undefined;
  const close = (): Promise<void> => {
    closed = true;
    active?.abort();
    return closing ??= backend.close();
  };
  app.onRequest("initialize", ({ params }) => {
    if (initialized || params.protocolVersion !== PROTOCOL_VERSION || closed) throw RequestError.invalidParams("Unsupported initialization");
    initialized = true;
    return { protocolVersion: PROTOCOL_VERSION, agentCapabilities: { loadSession: false }, authMethods: [], agentInfo: { name: `hearth-${launch.provider}`, version: "1.0.0" } };
  });
  app.onRequest("session/new", async ({ params }) => {
    if (!initialized || closed || session || params.cwd !== launch.workspace || params.mcpServers.length || params.additionalDirectories?.length) throw RequestError.invalidParams("Only the admitted workspace with no MCP is supported");
    // Reserve before awaiting: concurrent session/new cannot spawn two vendors.
    session = randomUUID();
    try { await backend.start(); }
    catch { await close(); throw RequestError.internalError("Provider start failed"); }
    return { sessionId: session, _meta: { hearth: launch.binding } };
  });
  app.onNotification("session/cancel", async ({ params }) => {
    if (params.sessionId === session && active) await close();
  });
  app.onRequest("session/prompt", async ({ params, client, signal }) => {
    if (closed || !session || params.sessionId !== session || active || params.prompt.length !== 1 || params.prompt[0].type !== "text" || Buffer.byteLength(params.prompt[0].text) > 256 * 1024) throw RequestError.invalidParams("Unknown session, concurrent turn or unsupported prompt");
    const turn = new AbortController();
    const toolPrefix = `${launch.binding.run}:${++turnSequence}:`;
    const seenTools = new Set<string>();
    active = turn;
    const abort = () => { void close(); };
    signal.addEventListener("abort", abort, { once: true });
    if (signal.aborted) abort();
    let permissions = 0;
    try {
      const stopReason = await backend.prompt(params.prompt[0].text, {
        signal: turn.signal,
        async update(update) {
          if (turn.signal.aborted || closed) return;
          if (Buffer.byteLength(JSON.stringify(update)) > 512 * 1024) throw new Error("Provider update exceeds limit");
          if (update.sessionUpdate === "tool_call" || update.sessionUpdate === "tool_call_update") {
            const toolCallId = toolPrefix + update.toolCallId;
            if (seenTools.size >= 4096 && !seenTools.has(toolCallId)) throw new Error("Native tool identity limit exceeded");
            if (update.sessionUpdate === "tool_call_update" && !seenTools.has(toolCallId)) throw new Error("Native result has no matching tool call");
            if (update.sessionUpdate === "tool_call" && seenTools.has(toolCallId)) update = { ...update, sessionUpdate: "tool_call_update", toolCallId };
            else { seenTools.add(toolCallId); update = { ...update, toolCallId }; }
          }
          await client.notify("session/update", { sessionId: session!, update, _meta: { hearth: launch.binding } });
        },
        async permission(nativeId, title, kind, input) {
          if (closed || turn.signal.aborted || permissions >= 8 || seenTools.size >= 4096 || nativeId.length > 256 || !nativeId.length || title.length > 1024 || Buffer.byteLength(JSON.stringify(input)) > 256 * 1024) return false;
          permissions++;
          const toolCallId = toolPrefix + nativeId;
          try {
            const sessionUpdate = seenTools.has(toolCallId) ? "tool_call_update" as const : "tool_call" as const;
            seenTools.add(toolCallId);
            await client.notify("session/update", { sessionId: session!, update: { sessionUpdate, toolCallId, title, kind, status: "pending", rawInput: input }, _meta: { hearth: launch.binding } });
            if (closed || turn.signal.aborted) return false;
            const permissionSignal = AbortSignal.any([turn.signal, AbortSignal.timeout(60_000)]);
            const cancelled = Promise.withResolvers<never>();
            const cancel = () => { turn.abort(); cancelled.reject(new Error("Permission interrupted")); };
            permissionSignal.addEventListener("abort", cancel, { once: true });
            if (permissionSignal.aborted) cancel();
            const requested = client.request("session/request_permission", {
              sessionId: session!, toolCall: { toolCallId, title, kind, status: "pending", rawInput: input },
              options: [{ optionId: "allow", name: "Allow once", kind: "allow_once" }, { optionId: "deny", name: "Deny once", kind: "reject_once" }],
              _meta: { hearth: launch.binding },
            }, { cancellationSignal: permissionSignal });
            let response;
            try { response = await Promise.race([requested, cancelled.promise]); }
            finally { permissionSignal.removeEventListener("abort", cancel); }
            const allowed = !closed && !turn.signal.aborted && response.outcome.outcome === "selected" && response.outcome.optionId === "allow";
            if (!closed && !turn.signal.aborted) await client.notify("session/update", { sessionId: session!, update: { sessionUpdate: "tool_call_update", toolCallId, status: allowed ? "in_progress" : "failed" }, _meta: { hearth: launch.binding } });
            return allowed && !closed && !turn.signal.aborted;
          } catch { return false; }
          finally { permissions--; }
        },
      });
      return { stopReason: turn.signal.aborted ? "cancelled" as const : stopReason, _meta: { hearth: launch.binding, verified: false } };
    } catch {
      if (turn.signal.aborted) return { stopReason: "cancelled" };
      await close();
      throw RequestError.internalError("Provider interrupted; reconcile before continuing");
    } finally {
      turn.abort();
      signal.removeEventListener("abort", abort);
      active = undefined;
    }
  });
  return { app, close };
}
