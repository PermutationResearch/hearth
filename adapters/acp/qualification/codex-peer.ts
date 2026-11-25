// Scripted local wire peer for CodexBackend regressions. Never a vendor/runtime adapter.
import { createInterface } from "node:readline";
import { appendFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

// The vendor arguments Hearth launched with follow the scenario and workspace.
const [scenario, workspace, ...launchArgs] = process.argv.slice(2);
const threadId = "thread-live";
let turn = 0;
let approvalTurn = "";
const send = (message: unknown) => process.stdout.write(JSON.stringify(message) + "\n");
const notify = (method: string, params: unknown) => send({ method, params });
const complete = (turnId: string) => notify("turn/completed", { threadId, turn: { id: turnId, status: "completed" } });
// A failed model call, as the pinned Codex reports it before a retry or a failed turn.
const errorNotice = (turnId: string, willRetry: boolean) => notify("error", { threadId, turnId, willRetry, error: { message: willRetry ? "Reconnecting... 1/1" : "Scripted model failure", codexErrorInfo: willRetry ? { responseStreamDisconnected: { httpStatusCode: null } } : "internalServerError", additionalDetails: null } });
const fail = (turnId: string) => { errorNotice(turnId, false); notify("turn/completed", { threadId, turn: { id: turnId, status: "failed", error: { message: "Scripted model failure" } } }); };
const approval = (turnId: string, method = "item/commandExecution/requestApproval", claimedThread = threadId) => {
  approvalTurn = turnId;
  send({ id: 700, method, params: { threadId: claimedThread, turnId, itemId: "owned-command", command: "scripted-owned-effect", cwd: workspace } });
};

for await (const line of createInterface({ input: process.stdin })) {
  const message = JSON.parse(line);
  if (message.method === "initialize") send({ id: message.id, result: {} });
  else if (message.method === "thread/start") {
    if (scenario === "record-start") {
      writeFileSync(join(workspace, "thread-start.json"), JSON.stringify(message.params), { mode: 0o600 });
      writeFileSync(join(workspace, "launch-args.json"), JSON.stringify(launchArgs), { mode: 0o600 });
    }
    if (scenario === "startup-config-warning") notify("configWarning", { summary: "Qualification warning", details: null });
    if (scenario.startsWith("startup-remote-")) notify("remoteControl/status/changed", { status: scenario.slice("startup-remote-".length), serverName: "fixture", installationId: "fixture", environmentId: null });
    if (scenario.startsWith("startup-remote-") && scenario !== "startup-remote-disabled") continue;
    send({ id: message.id, result: { thread: { id: threadId } } });
  }
  else if (message.method === "turn/start") {
    const current = `turn-${++turn}`;
    const ack = () => send({ id: message.id, result: { turn: { id: current } } });
    if (scenario === "stale-approval") { approval("turn-old"); ack(); }
    else if (scenario === "early-approval") { approval(current); ack(); }
    else if (scenario === "start-error") { approval(current); send({ id: message.id, error: { code: -32603, message: "Scripted start refused" } }); }
    else if (scenario === "stale-completion" && turn === 2) { complete("turn-1"); ack(); }
    else if (scenario === "final-error" && turn === 1) { ack(); fail(current); }
    else {
      ack();
      if (scenario === "unknown-notification") {
        notify("fixture/unknownExecution", { threadId, turnId: current }); complete(current);
      } else if (scenario === "foreign-error") {
        errorNotice("turn-old", false); complete(current);
      } else if (scenario.startsWith("unsupported-item:")) {
        notify("item/started", { threadId, turnId: current, item: { id: "unsupported", type: scenario.split(":")[1] } }); complete(current);
      } else {
        if (scenario === "known-telemetry") {
          notify("thread/tokenUsage/updated", { threadId, turnId: current, tokenUsage: {} });
          notify("item/started", { threadId, turnId: current, item: { id: "reasoning", type: "reasoning", summary: [], content: [] } });
        }
        if (scenario === "retrying-error") errorNotice(current, true);
        approval(current, scenario === "file-approval" ? "item/fileChange/requestApproval" : undefined, scenario === "foreign-thread" ? "thread-other" : undefined);
      }
    }
  } else if (message.id === 700 && !message.method) {
    if (message.result?.decision === "accept") appendFileSync(join(workspace, "effects"), approvalTurn + "\n", { mode: 0o600 });
    complete(`turn-${turn}`);
  }
}
