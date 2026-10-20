import { query } from "@anthropic-ai/claude-agent-sdk";
import type { Options, Query, SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";
import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { z } from "zod";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { claudeInitializationSchema, verifyClaudeArtifact } from "./runtime-admission.ts";
import type { StopReason, ToolKind } from "@agentclientprotocol/sdk";
import type { Backend, TurnContext } from "./backend.ts";
import type { Launch } from "./launch.ts";
import { nativeEnvironment } from "./launch.ts";
import { stopGroup } from "./native-process.ts";

const tools: Record<string, ToolKind> = { Read: "read", Write: "edit", Edit: "edit", Glob: "search", Grep: "search", Bash: "execute" };

// Optional plugins remain disabled; the pinned embedded security guard is mandatory.
export const claudePolicy = {
  tools: Object.keys(tools), allowedTools: [],
  disallowedTools: ["Agent", "Task", "TaskOutput", "TaskStop", "Skill", "WebFetch", "WebSearch"],
  settingSources: [], skills: [], agents: {}, plugins: [], mcpServers: {}, strictMcpConfig: true,
  settings: { syncClaudeAiPlugins: false, disableBundledSkills: true, enabledPlugins: { "agents-md@builtin": false, "plugin-authoring@builtin": false } },
  managedSettings: { allowedMcpServers: [], strictKnownMarketplaces: [] },
  permissionMode: "default", persistSession: false, maxTurns: 32, includePartialMessages: true,
} satisfies Options;

export class ClaudeBackend implements Backend {
  private launch: Launch;
  private run: Query | undefined;
  private context: TurnContext | undefined;
  private child: ChildProcess | undefined;
  private exited: Promise<void> | undefined;
  private next = Promise.withResolvers<SDKUserMessage | undefined>();
  private stopped = false;
  private seen = new Set<string>();
  private nativeSession: string | undefined;
  private admitted = false;
  constructor(launch: Launch) { this.launch = launch; }
  async start(): Promise<void> {
    const launch = this.launch;
    if (process.platform !== "linux" || process.arch !== "arm64") throw new Error("Claude runtime platform is unqualified");
    const root = dirname(fileURLToPath(import.meta.url));
    await verifyClaudeArtifact(root, launch.runtimeAdmission);
    const executable = join(root, "node_modules/@anthropic-ai/claude-agent-sdk-linux-arm64/claude");
    const self = this;
    async function* input(): AsyncGenerator<SDKUserMessage> {
      while (!self.stopped) {
        const item = await self.next.promise;
        self.next = Promise.withResolvers<SDKUserMessage | undefined>();
        if (!item) return;
        yield item;
      }
    }
    this.run = query({ prompt: input(), options: {
      ...claudePolicy, cwd: launch.workspace, model: launch.model, pathToClaudeCodeExecutable: executable,
      env: { ...nativeEnvironment(launch), ANTHROPIC_BASE_URL: launch.gateway.url, ANTHROPIC_API_KEY: launch.gateway.token },
      hooks: {
        PreToolUse: [{ hooks: [async (event) => {
          if (event.hook_event_name !== "PreToolUse") throw new Error("Unexpected native hook");
          const context = this.context;
          const kind = Object.hasOwn(tools, event.tool_name) ? tools[event.tool_name] : undefined;
          const input = z.record(z.string(), z.unknown()).parse(event.tool_input);
          let allowed = false;
          if (this.admitted && context && !context.signal.aborted && kind && !this.seen.has(event.tool_use_id) && input.run_in_background !== true) {
            this.seen.add(event.tool_use_id);
            allowed = await context.permission(event.tool_use_id, `Claude ${event.tool_name}`, kind, { tool: event.tool_name, input });
          }
          return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: allowed && !context?.signal.aborted && !this.stopped ? "allow" : "deny" } };
        }] }],
        PostToolUse: [{ hooks: [async (event) => {
          if (event.hook_event_name !== "PostToolUse") throw new Error("Unexpected native hook");
          await this.context?.update({ sessionUpdate: "tool_call_update", toolCallId: event.tool_use_id, status: "completed", rawOutput: event.tool_response });
          return {};
        }] }],
        PostToolUseFailure: [{ hooks: [async (event) => {
          if (event.hook_event_name !== "PostToolUseFailure") throw new Error("Unexpected native hook");
          await this.context?.update({ sessionUpdate: "tool_call_update", toolCallId: event.tool_use_id, status: "failed" });
          return {};
        }] }],
      },
      canUseTool: async () => ({ behavior: "deny", message: "No unmediated permission fallback" }),
      spawnClaudeCodeProcess(options) {
        if (options.command !== executable) throw new Error("Claude executable differs from admitted runtime");
        const child = spawn(options.command, options.args, { cwd: launch.workspace, env: {
          ...nativeEnvironment(launch), ANTHROPIC_BASE_URL: launch.gateway.url, ANTHROPIC_API_KEY: launch.gateway.token,
          CLAUDE_CODE_ENTRYPOINT: "sdk-ts",
        }, detached: true, stdio: ["pipe", "pipe", "pipe"] });
        child.stderr.resume();
        self.child = child;
        const exited = Promise.withResolvers<void>();
        child.once("close", () => exited.resolve());
        self.exited = exited.promise;
        return child;
      },
    } });
  }
  async prompt(text: string, context: TurnContext): Promise<StopReason> {
    if (!this.run || this.stopped || this.context) throw new Error("Native session unavailable");
    this.context = context;
    this.seen.clear();
    const abort = () => { void this.close(); };
    let streamedText = false;
    context.signal.addEventListener("abort", abort, { once: true });
    try {
      if (context.signal.aborted) return "cancelled";
      this.next.resolve({ type: "user", message: { role: "user", content: text }, parent_tool_use_id: null, session_id: "" });
      for (;;) {
        const item = await this.run.next();
        if (item.done) throw new Error("Native session ended without result");
        const message = item.value;
        if ("session_id" in message && typeof message.session_id === "string") {
          if (this.nativeSession && message.session_id !== this.nativeSession) throw new Error("Native session scope mismatch");
          this.nativeSession = message.session_id;
        }
        if ("parent_tool_use_id" in message && message.parent_tool_use_id) throw new Error("Native subagent messages are unsupported");
        if (message.type === "system" && message.subtype === "init") {
          this.admitted = false;
          claudeInitializationSchema.parse(message);
          const unexpected = message.tools.filter((tool) => !Object.hasOwn(tools, tool));
          if (unexpected.length) throw new Error(`Unexpected native tools: ${unexpected.join(",")}`);
          this.admitted = true;
        } else if (message.type === "stream_event" && message.event.type === "content_block_delta" && message.event.delta.type === "text_delta") {
          if (!this.admitted) throw new Error("Native initialization required");
          streamedText = true;
          await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: message.event.delta.text } });
        } else if (message.type === "result") {
          if (!this.admitted) throw new Error("Native initialization required");
          if (message.subtype !== "success" || message.is_error) throw new Error("Native turn failed");
          if (!streamedText && message.result) await context.update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: message.result } });
          return context.signal.aborted ? "cancelled" : "end_turn";
        }
      }
    } finally { context.signal.removeEventListener("abort", abort); this.context = undefined; }
  }
  async close(): Promise<void> {
    this.admitted = false;
    this.stopped = true;
    this.next.resolve(undefined);
    try { this.run?.close(); }
    finally { stopGroup(this.child?.pid); await this.exited; }
  }
}
