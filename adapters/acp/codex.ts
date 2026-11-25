import { fileURLToPath } from "node:url";
import { z } from "zod";
import type { Backend, TurnContext } from "./backend.ts";
import type { Launch } from "./launch.ts";
import { nativeEnvironment } from "./launch.ts";
import { NativeProcess } from "./native-process.ts";
import type { NativeMessage } from "./native-process.ts";
import type { StopReason } from "@agentclientprotocol/sdk";

const started = z.object({ thread: z.object({ id: z.string() }) });
const turnStarted = z.object({ turn: z.object({ id: z.string() }) });
const scoped = z.object({ threadId: z.string(), turnId: z.string() }).passthrough();
const completion = z.object({ threadId: z.string(), turn: z.object({ id: z.string(), status: z.enum(["completed", "interrupted", "failed"]), error: z.unknown().optional() }) });
const itemTypes = z.enum(["userMessage", "agentMessage", "plan", "reasoning", "contextCompaction", "commandExecution", "fileChange"]);
const configWarning = z.object({ summary: z.string().max(4096), details: z.string().max(64 * 1024).nullish() }).passthrough();
// The bounded profile has no external controller. A status notification is
// informational only when that capability remains disabled.
const remoteDisabled = z.object({ status: z.literal("disabled"), serverName: z.string().max(1024), installationId: z.string().max(1024), environmentId: z.string().max(1024).nullish() }).passthrough();
// Codex reports a failed model call with `error`: before a retry (willRetry),
// or before turn/completed with status "failed". The completion ends the turn;
// the notice itself decides nothing, so it must not end the native session.
const errorNotice = scoped.extend({ willRetry: z.boolean(), error: z.object({ message: z.string().max(64 * 1024) }).passthrough() });
// Explicit non-authoritative notifications from the pinned 0.163.0 protocol.
const telemetry = new Set([
  "thread/started", "thread/status/changed", "thread/tokenUsage/updated", "thread/name/updated", "thread/compacted",
  "turn/started", "turn/diff/updated", "turn/plan/updated", "item/plan/delta",
  "item/reasoning/summaryTextDelta", "item/reasoning/summaryPartAdded", "item/reasoning/textDelta",
  "item/commandExecution/outputDelta", "item/commandExecution/terminalInteraction", "item/fileChange/outputDelta", "item/fileChange/patchUpdated",
  "serverRequest/resolved", "account/rateLimits/updated", "model/safetyBuffering/updated", "model/verification",
]);

export class CodexBackend implements Backend {
  private launch: Launch;
  private process: NativeProcess | undefined;
  private thread: string | undefined;
  private turnReady: Promise<string> | undefined;
  private context: TurnContext | undefined;
  private streamedItems = new Set<string>();
  private completed: { promise: Promise<StopReason>; resolve(value: StopReason): void; reject(error: Error): void } | undefined;
  constructor(launch: Launch) { this.launch = launch; }
  async start(): Promise<void> {
    const launch = this.launch;
    const executable = fileURLToPath(new URL("./node_modules/@openai/codex/bin/codex.js", import.meta.url));
    // Codex retries a failed call (request_max_retries, default 4) inside each
    // stream attempt (stream_max_retries, default 5), up to 30 gateway calls for
    // one failing step. With no stream retry, one step makes at most 3 calls,
    // the built-in agent's limit; a dropped stream fails the turn instead.
    // Commands inherit Codex's environment, which holds the gateway grant Codex
    // itself needs, so the grant is excluded from every command's environment.
    const config = [
      'model_provider="hearth"', `model=${JSON.stringify(launch.model)}`,
      `model_providers.hearth={name="Hearth",base_url=${JSON.stringify(`${launch.gateway.url.replace(/\/$/, "")}/v1`)},wire_api="responses",env_key="HEARTH_GATEWAY_GRANT",requires_openai_auth=false,request_max_retries=2,stream_max_retries=0}`,
      'shell_environment_policy.exclude=["HEARTH_GATEWAY_GRANT"]',
      'analytics.enabled=false', 'features.multi_agent=false', 'features.shell_snapshot=false',
    ].flatMap((value) => ["-c", value]);
    this.process = new NativeProcess(process.execPath, [executable, ...config, "app-server", "--stdio"], launch.workspace,
      { ...nativeEnvironment(launch), HEARTH_GATEWAY_GRANT: launch.gateway.token },
      (message) => this.receive(message), (error) => { this.completed?.reject(error); });
    await this.process.request("initialize", { clientInfo: { name: "hearth-owned-acp", version: "1.0.0" }, capabilities: { experimentalApi: false } });
    await this.process.send({ method: "initialized" });
    const result = started.parse(await this.process.request("thread/start", {
      cwd: launch.workspace, ephemeral: true, modelProvider: "hearth", model: launch.model,
      approvalPolicy: "untrusted", sandbox: "workspace-write", config: { mcp_servers: {} },
    }));
    this.thread = result.thread.id;
  }
  private async activeContext(threadId: string, turnId: string): Promise<TurnContext> {
    const context = this.context;
    const ready = this.turnReady;
    if (!context || !ready || threadId !== this.thread) throw new Error("Native turn scope mismatch");
    const expected = await ready;
    if (this.context !== context || this.turnReady !== ready || context.signal.aborted || turnId !== expected) throw new Error("Native turn scope mismatch");
    return context;
  }
  private async receive(message: NativeMessage): Promise<void> {
    if (!message.method) throw new Error("Native message has no method");
    if (message.id !== undefined) {
      if (!this.process) throw new Error("No native process");
      if (!["item/commandExecution/requestApproval", "item/fileChange/requestApproval"].includes(message.method) || !this.context || !this.thread) {
        await this.process.send({ id: message.id, error: { code: -32601, message: "Unsupported native capability" } });
        return;
      }
      const params = scoped.extend({ itemId: z.string() }).parse(message.params);
      const ready = this.turnReady;
      const context = await this.activeContext(params.threadId, params.turnId);
      const allow = await context.permission(params.itemId, message.method === "item/fileChange/requestApproval" ? "Codex file change" : "Codex command", message.method === "item/fileChange/requestApproval" ? "edit" : "execute", params);
      await this.process.send({ id: message.id, result: { decision: allow && this.context === context && this.turnReady === ready && !context.signal.aborted ? "accept" : "decline" } });
      return;
    }
    if (message.method === "configWarning") {
      configWarning.parse(message.params);
    } else if (message.method === "remoteControl/status/changed") {
      remoteDisabled.parse(message.params);
    } else if (message.method === "error") {
      const params = errorNotice.parse(message.params);
      await this.activeContext(params.threadId, params.turnId);
    } else if (message.method === "item/agentMessage/delta") {
      const params = scoped.extend({ itemId: z.string(), delta: z.string().max(512 * 1024) }).parse(message.params);
      const context = await this.activeContext(params.threadId, params.turnId);
      this.streamedItems.add(params.itemId);
      if (this.streamedItems.size > 4096) throw new Error("Native message identity limit exceeded");
      await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: params.delta } });
    } else if (message.method === "turn/completed") {
      const params = completion.parse(message.params);
      await this.activeContext(params.threadId, params.turn.id);
      if (params.turn.status === "failed" || params.turn.error != null) this.completed?.reject(new Error("Native turn failed"));
      else this.completed?.resolve(params.turn.status === "interrupted" ? "cancelled" : "end_turn");
    } else if (message.method === "item/started" || message.method === "item/completed") {
      const params = scoped.extend({ item: z.object({ id: z.string(), type: itemTypes }).passthrough() }).parse(message.params);
      const context = await this.activeContext(params.threadId, params.turnId);
      if (message.method === "item/completed" && params.item.type === "agentMessage" && typeof params.item.text === "string" && !this.streamedItems.has(params.item.id)) {
        await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: params.item.text } });
      }
      if (["commandExecution", "fileChange"].includes(params.item.type)) await context.update({
        sessionUpdate: message.method === "item/started" ? "tool_call" : "tool_call_update",
        toolCallId: params.item.id, title: `Codex ${params.item.type}`,
        status: message.method === "item/started" ? "in_progress" : params.item.status === "failed" || params.item.status === "declined" || (typeof params.item.exitCode === "number" && params.item.exitCode !== 0) ? "failed" : "completed", rawOutput: params.item,
      });
    } else if (!telemetry.has(message.method)) throw new Error("Unsupported native notification");
  }
  async prompt(text: string, context: TurnContext): Promise<StopReason> {
    if (!this.process || !this.thread || this.context) throw new Error("Native session unavailable");
    this.context = context;
    this.streamedItems.clear();
    this.completed = Promise.withResolvers<StopReason>();
    void this.completed.promise.catch(() => {});
    const ready = Promise.withResolvers<string>();
    void ready.promise.catch(() => {});
    this.turnReady = ready.promise;
    const abort = () => { void this.close(); };
    context.signal.addEventListener("abort", abort, { once: true });
    try {
      if (context.signal.aborted) return "cancelled";
      const result = turnStarted.parse(await this.process.request("turn/start", { threadId: this.thread, input: [{ type: "text", text, text_elements: [] }] }));
      ready.resolve(result.turn.id);
      return await this.completed.promise;
    } finally {
      ready.reject(new Error("Native turn is no longer active"));
      context.signal.removeEventListener("abort", abort);
      this.context = undefined;
      this.turnReady = undefined;
      this.completed = undefined;
    }
  }
  async close(): Promise<void> {
    this.completed?.reject(new Error("Native session stopped"));
    await this.process?.close();
  }
}
