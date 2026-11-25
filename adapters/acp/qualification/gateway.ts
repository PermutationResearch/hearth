// Local scripted wire fixture, not Hearth's authenticated production gateway.
// SSE shapes follow docs/fixtures/slice-3-piece-0/harness/gateway.py.
import { once } from "node:events";
import { createServer } from "node:http";
import type { ServerResponse } from "node:http";
import { gunzipSync, zstdDecompressSync } from "node:zlib";

export type Tool = { name: string; arguments: Record<string, unknown> };
// tokenInBody: the expected token appears in the request body, where only a
// leak (for example a command's output) can put it.
export type GatewayObservation = { path: string; tools: string[]; readFixtureSeen: boolean; authorized: boolean; tokenInBody: boolean; model?: string };
// failFirst: answer that many model requests with HTTP 500 before replying.
export async function gateway(tool?: Tool, expectedToken?: string, listenPort = 0, failFirst = 0) {
  if (!Number.isInteger(listenPort) || listenPort < 0 || listenPort > 65535) throw new Error("Invalid fixture listen port");
  const observed: GatewayObservation[] = [];
  let toolSent = false;
  let failed = 0;
  const server = createServer(async (request, response) => {
    try {
      const chunks: Buffer[] = [];
      let bytes = 0;
      for await (const chunk of request) {
        bytes += chunk.length;
        if (bytes > 1024 * 1024) { response.writeHead(413).end(); return; }
        chunks.push(chunk);
      }
      let raw = Buffer.concat(chunks);
      if (request.headers["content-encoding"] === "zstd") raw = zstdDecompressSync(raw, { maxOutputLength: 1024 * 1024 });
      if (request.headers["content-encoding"] === "gzip") raw = gunzipSync(raw, { maxOutputLength: 1024 * 1024 });
      const body = raw.length ? JSON.parse(raw.toString()) : {};
      const tools = (body.tools ?? []).map((value: { name?: string; type?: string }) => value.name ?? value.type);
      const authorized = !expectedToken || request.headers.authorization === `Bearer ${expectedToken}` || request.headers["x-api-key"] === expectedToken;
      observed.push({ path: request.url ?? "", tools, readFixtureSeen: raw.includes("HEARTH_QUALIFICATION_READ_MARKER"), authorized, tokenInBody: !!expectedToken && raw.includes(expectedToken), model: typeof body.model === "string" ? body.model : undefined });
      if (!authorized) { response.writeHead(401).end(); return; }
      if (request.url?.startsWith("/v1/messages/count_tokens")) {
        response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ input_tokens: 16 }));
        return;
      }
      if (request.url !== "/v1/responses" && !request.url?.startsWith("/v1/messages?" ) && request.url !== "/v1/messages") {
        response.writeHead(404).end(); return;
      }
      if (failed < failFirst) {
        failed++;
        response.writeHead(500, { "content-type": "application/json" }).end('{"error":{"message":"qualification gateway failure"}}');
        return;
      }
      const nextTool = tool && !toolSent && tools.includes(tool.name) ? tool : undefined;
      if (nextTool) toolSent = true;
      response.writeHead(200, { "content-type": "text/event-stream", connection: "close" });
      if (request.url === "/v1/responses") openai(response, body.model, nextTool);
      else anthropic(response, body.model, nextTool);
      response.end();
    } catch {
      if (!response.headersSent) response.writeHead(400);
      response.end();
    }
  });
  server.listen(listenPort, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Missing fixture port");
  return {
    url: `http://127.0.0.1:${address.port}`,
    observed,
    async close(): Promise<void> {
      const closed = new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
      server.closeAllConnections();
      await closed;
    },
  };
}

function event(response: ServerResponse, type: string, fields: Record<string, unknown>): void {
  response.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...fields })}\n\n`);
}
function openai(response: ServerResponse, model: string, tool?: Tool): void {
  const item = tool
    ? { type: "function_call", id: "fc_qualification", call_id: "call_qualification", name: tool.name, arguments: JSON.stringify(tool.arguments), status: "completed" }
    : { type: "message", id: "msg_qualification", role: "assistant", status: "completed", content: [{ type: "output_text", text: "qualification ok", annotations: [] }] };
  const base = { id: "resp_qualification", object: "response", created_at: 1, model };
  event(response, "response.created", { sequence_number: 0, response: { ...base, status: "in_progress", output: [] } });
  event(response, "response.output_item.added", { sequence_number: 1, output_index: 0, item: { ...item, status: "in_progress", ...(tool ? { arguments: "" } : { content: [] }) } });
  if (tool) {
    event(response, "response.function_call_arguments.delta", { sequence_number: 2, item_id: item.id, output_index: 0, delta: JSON.stringify(tool.arguments) });
    event(response, "response.function_call_arguments.done", { sequence_number: 3, item_id: item.id, output_index: 0, arguments: JSON.stringify(tool.arguments) });
  } else event(response, "response.output_text.delta", { sequence_number: 2, item_id: item.id, output_index: 0, content_index: 0, delta: "qualification ok" });
  event(response, "response.output_item.done", { sequence_number: 4, output_index: 0, item });
  event(response, "response.completed", { sequence_number: 5, response: { ...base, status: "completed", output: [item], usage: { input_tokens: 16, output_tokens: 3, total_tokens: 19, input_tokens_details: { cached_tokens: 0 }, output_tokens_details: { reasoning_tokens: 0 } } } });
}
function anthropic(response: ServerResponse, model: string, tool?: Tool): void {
  event(response, "message_start", { message: { id: "msg_qualification", type: "message", role: "assistant", model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 16, output_tokens: 1, cache_creation_input_tokens: 0, cache_read_input_tokens: 0 } } });
  event(response, "content_block_start", { index: 0, content_block: tool ? { type: "tool_use", id: "toolu_qualification", name: tool.name, input: {} } : { type: "text", text: "" } });
  event(response, "content_block_delta", { index: 0, delta: tool ? { type: "input_json_delta", partial_json: JSON.stringify(tool.arguments) } : { type: "text_delta", text: "qualification ok" } });
  event(response, "content_block_stop", { index: 0 });
  event(response, "message_delta", { delta: { stop_reason: tool ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 3 } });
  event(response, "message_stop", {});
}
