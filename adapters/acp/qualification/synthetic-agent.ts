// Qualification peer only. No vendor runtime, host callbacks or production entrypoint.
import { agent, ndJsonStream, PROTOCOL_VERSION, RequestError } from "@agentclientprotocol/sdk";
import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { Readable, Writable } from "node:stream";

const app = agent({ name: "hearth-synthetic-qualification" });
let initialized = false;
let sessionId: string | undefined;
let active: AbortController | undefined;

app.onRequest("initialize", () => {
  initialized = true;
  return {
    protocolVersion: PROTOCOL_VERSION,
    agentCapabilities: { loadSession: false },
    authMethods: [],
    agentInfo: { name: "hearth-synthetic-qualification", version: "0.0.0" },
  };
});
app.onRequest("session/new", ({ params }) => {
  if (!initialized || sessionId || params.cwd !== process.cwd() || params.mcpServers.length) {
    throw RequestError.invalidParams("Only one isolated, empty-MCP qualification session is supported");
  }
  sessionId = randomUUID();
  return { sessionId };
});
app.onNotification("session/cancel", ({ params }) => {
  if (params.sessionId === sessionId) active?.abort();
});
app.onRequest("session/prompt", async ({ params, client }) => {
  if (!sessionId || params.sessionId !== sessionId || active) {
    throw RequestError.invalidParams("Unknown session or turn already active");
  }
  if (params.prompt.length !== 1 || params.prompt[0].type !== "text" || params.prompt[0].text !== "write") {
    throw RequestError.invalidParams("Only the synthetic write scenario is supported");
  }
  const turn = new AbortController();
  active = turn;
  try {
    await client.notify("session/update", {
      sessionId,
      update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Awaiting permission" } },
    });
    const permission = await client.request("session/request_permission", {
      sessionId,
      toolCall: {
        toolCallId: randomUUID(), title: "Write qualification artifact", kind: "edit", status: "pending",
        rawInput: { path: "artifact.txt", content: "qualified\n" },
      },
      options: [
        { optionId: "allow", name: "Allow once", kind: "allow_once" },
        { optionId: "deny", name: "Deny once", kind: "reject_once" },
      ],
    });
    // Synchronous fixture write makes the cancellation check and effect indivisible
    // within this peer; it is not a production execution/approval implementation.
    if (turn.signal.aborted) return { stopReason: "cancelled" };
    if (permission.outcome.outcome === "selected" && permission.outcome.optionId === "allow") {
      writeFileSync("artifact.txt", "qualified\n", { flag: "wx", mode: 0o600 });
    }
    return { stopReason: "end_turn" };
  } finally {
    active = undefined;
  }
});
const connection = app.connect(ndJsonStream(
  // Node and DOM declarations disagree on BYOB generics; Node uses the same Web Stream at runtime.
  Writable.toWeb(process.stdout), Readable.toWeb(process.stdin) as ReadableStream<Uint8Array>, { maxMessageBytes: 64 * 1024 },
));
await connection.closed;
active?.abort();
