import { spawn } from "node:child_process";
import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { once } from "node:events";
import { z } from "zod";

export function stopGroup(pid: number | undefined): void {
  if (!pid) return;
  try { process.kill(-pid, "SIGKILL"); }
  catch (error) { if (!(error instanceof Error && "code" in error && error.code === "ESRCH")) throw error; }
}
const messageSchema = z.object({ id: z.union([z.number().int(), z.string()]).optional(), method: z.string().optional(), params: z.record(z.string(), z.unknown()).optional(), result: z.unknown().optional(), error: z.unknown().optional() });
export type NativeMessage = z.infer<typeof messageSchema>;

export class NativeProcess {
  readonly child: ChildProcessWithoutNullStreams;
  readonly exited: Promise<void>;
  readonly reader: Promise<void>;
  private nextId = 0;
  private closed = false;
  private waiting = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
  private handlers = new Set<Promise<void>>();
  private incoming = new Set<string | number>();
  private writes: Promise<void> = Promise.resolve();
  private queued = 0;
  constructor(command: string, args: string[], cwd: string, env: NodeJS.ProcessEnv, receive: (message: NativeMessage) => Promise<void>, failed: (error: Error) => void) {
    const child = spawn(command, args, { cwd, env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
    this.child = child;
    this.child.stderr.resume(); // Vendor diagnostics can contain credentials/content; do not forward.
    const exited = Promise.withResolvers<void>();
    this.child.once("close", () => exited.resolve());
    this.exited = exited.promise;
    this.child.once("error", () => this.fail(new Error("Native spawn failed"), failed));
    this.reader = (async () => {
      let buffer = Buffer.alloc(0);
      let notifications = Promise.resolve();
      for await (const chunk of child.stdout) {
        buffer = Buffer.concat([buffer, chunk]);
        let newline: number;
        while ((newline = buffer.indexOf(10)) !== -1) {
          if (newline > 1024 * 1024) throw new Error("Native frame exceeds limit");
          const line = buffer.subarray(0, newline);
          buffer = buffer.subarray(newline + 1);
          const message = messageSchema.parse(JSON.parse(line.toString("utf8")));
          if (message.id !== undefined && !message.method) {
            if (typeof message.id !== "number" || !this.waiting.has(message.id)) throw new Error("Unknown native response id");
            const waiter = this.waiting.get(message.id)!;
            this.waiting.delete(message.id);
            if (message.error !== undefined) waiter.reject(new Error("Native request rejected")); else waiter.resolve(message.result);
          } else {
            if (this.handlers.size >= 32) throw new Error("Native callback flood");
            if (message.id !== undefined) {
              if (this.incoming.has(message.id)) throw new Error("Duplicate native request id");
              this.incoming.add(message.id);
            }
            const dispatched = message.id === undefined ? notifications.then(() => receive(message)) : receive(message);
            const handled = dispatched.catch(() => this.fail(new Error("Invalid native callback"), failed));
            if (message.id === undefined) notifications = handled;
            this.handlers.add(handled);
            void handled.finally(() => {
              this.handlers.delete(handled);
              if (message.id !== undefined) this.incoming.delete(message.id);
            });
          }
        }
        if (buffer.length > 1024 * 1024) throw new Error("Native frame exceeds limit");
      }
      if (!this.closed) throw new Error("Native stream ended unexpectedly");
    })().catch(() => this.fail(new Error("Native transport interrupted"), failed));
  }
  private fail(error: Error, callback: (error: Error) => void): void {
    if (this.closed) return;
    this.closed = true;
    for (const waiter of this.waiting.values()) waiter.reject(error);
    this.waiting.clear();
    stopGroup(this.child.pid);
    callback(error);
  }
  async send(message: Record<string, unknown>): Promise<void> {
    if (this.closed || this.queued >= 32) throw new Error("Native transport unavailable");
    const line = JSON.stringify(message) + "\n";
    if (Buffer.byteLength(line) > 1024 * 1024) throw new Error("Native outgoing frame exceeds limit");
    this.queued++;
    const write = this.writes.then(async () => {
      if (!this.child.stdin.write(line)) await once(this.child.stdin, "drain", { signal: AbortSignal.timeout(10_000) });
    });
    this.writes = write.catch(() => {});
    try { await write; } finally { this.queued--; }
  }
  async request(method: string, params: Record<string, unknown>): Promise<unknown> {
    if (this.waiting.size >= 8) throw new Error("Too many native requests");
    const id = ++this.nextId;
    const waiter = Promise.withResolvers<unknown>();
    void waiter.promise.catch(() => {});
    this.waiting.set(id, waiter);
    const signal = AbortSignal.timeout(60_000);
    const abort = () => waiter.reject(new Error("Native request timed out"));
    signal.addEventListener("abort", abort, { once: true });
    try { await this.send({ id, method, params }); return await waiter.promise; }
    finally { signal.removeEventListener("abort", abort); this.waiting.delete(id); }
  }
  async close(): Promise<void> {
    const alreadyStopped = this.closed;
    this.closed = true;
    for (const waiter of this.waiting.values()) waiter.reject(new Error("Native process stopped"));
    this.waiting.clear();
    if (!alreadyStopped) stopGroup(this.child.pid);
    await this.exited;
    await this.reader;
    await Promise.all(this.handlers);
  }
}
