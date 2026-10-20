import { ndJsonStream } from "@agentclientprotocol/sdk";
import { Readable, Writable } from "node:stream";
import { createAdapter } from "./adapter.ts";
import { readLaunch } from "./launch.ts";
import { CodexBackend } from "./codex.ts";
import { ClaudeBackend } from "./claude.ts";

try {
  const launch = await readLaunch();
  const backend = launch.provider === "codex" ? new CodexBackend(launch) : new ClaudeBackend(launch);
  const adapter = createAdapter(launch, backend);
  const connection = adapter.app.connect(ndJsonStream(
    Writable.toWeb(process.stdout), Readable.toWeb(process.stdin) as ReadableStream<Uint8Array>, { maxMessageBytes: 1024 * 1024 },
  ));
  const stop = () => { connection.close(); void adapter.close(); };
  process.once("SIGTERM", stop);
  process.once("SIGINT", stop);
  try { await connection.closed; }
  finally {
    await adapter.close();
    process.removeListener("SIGTERM", stop);
    process.removeListener("SIGINT", stop);
  }
} catch {
  // Launch documents, provider errors and stderr can contain credentials/private text.
  process.stderr.write("Hearth adapter interrupted or launch refused; reconcile owned process state.\n");
  process.exitCode = 1;
}
