import { z } from "zod";
import { constants, createReadStream } from "node:fs";
import { lstat, mkdir, open, realpath } from "node:fs/promises";
import { isAbsolute, normalize } from "node:path";
import { runtimeAdmissionSchema } from "./runtime-admission.ts";

const identifier = z.string().min(1).max(200).regex(/^[a-zA-Z0-9_.:-]+$/);
const absolute = z.string().max(4096).refine((value) => isAbsolute(value) && normalize(value) === value);
export const launchSchema = z.strictObject({
  version: z.literal(1), provider: z.enum(["codex", "claude_agent"]),
  binding: z.strictObject({ person: identifier, machine: identifier, thread: identifier, run: identifier, modelRoute: identifier, epoch: z.number().int().positive(), policyDigest: z.string().regex(/^sha256:[a-f0-9]{64}$/) }),
  workspace: absolute, stateDirectory: absolute, model: z.string().min(1).max(256).regex(/^[\x21-\x7e]+$/),
  runtimeAdmission: runtimeAdmissionSchema.optional(),
  gateway: z.strictObject({
    url: z.url().refine((value) => {
      const url = new URL(value);
      return url.protocol === "http:" && ["127.0.0.1", "[::1]"].includes(url.hostname) && !url.username && !url.password && !url.search && !url.hash && url.pathname === "/";
    }),
    token: z.string().min(1).max(8192).regex(/^[\x21-\x7e]+$/),
  }),
}).superRefine((launch, context) => {
  if (launch.provider === "claude_agent" && !launch.runtimeAdmission) context.addIssue({ code: "custom", path: ["runtimeAdmission"], message: "Claude requires trusted runtime admission" });
});
export type Launch = z.infer<typeof launchSchema>;

async function readBounded(input: AsyncIterable<Uint8Array>): Promise<Launch> {
  let bytes = 0;
  const chunks: Uint8Array[] = [];
  for await (const chunk of input) {
    bytes += chunk.length;
    if (bytes > 16 * 1024) throw new Error("Launch document exceeds limit");
    chunks.push(chunk);
  }
  return launchSchema.parse(JSON.parse(Buffer.concat(chunks).toString("utf8")));
}

export async function readCredential(path: string): Promise<Launch> {
  absolute.parse(path);
  if (await realpath(path) !== path) throw new Error("Credential path must be canonical");
  const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const info = await file.stat();
    if (!info.isFile() || info.size > 16 * 1024 || (info.uid !== 0 && info.uid !== process.getuid?.()) || (info.mode & 0o227) !== 0) throw new Error("Credential must be a bounded, private read-only regular file");
    return await readBounded(file.createReadStream({ autoClose: false, signal: AbortSignal.timeout(10_000) }));
  } finally { await file.close(); }
}

export async function readLaunch(): Promise<Launch> {
  if (process.platform !== "linux" || process.getuid?.() === 0) throw new Error("Adapter requires a non-root Linux guest account");
  const args = process.argv.slice(2);
  let launch: Launch;
  if (!args.length) launch = await readBounded(createReadStream("", { fd: 3, autoClose: true, signal: AbortSignal.timeout(10_000) }));
  else if (args.length === 2 && args[0] === "--launch-credential") launch = await readCredential(args[1]);
  else throw new Error("Unsupported launch arguments");
  if (await realpath(launch.workspace) !== launch.workspace || process.cwd() !== launch.workspace) throw new Error("Workspace does not match admitted guest cwd");
  // State must be fresh. A same-uid guest can still tamper; the supervisor owns isolation.
  const parent = await realpath(normalize(`${launch.stateDirectory}/..`));
  if (`${parent}/${launch.stateDirectory.split("/").at(-1)}` !== launch.stateDirectory) throw new Error("State parent must not traverse symlinks");
  await mkdir(launch.stateDirectory, { mode: 0o700 });
  const state = await lstat(launch.stateDirectory);
  if (!state.isDirectory() || state.uid !== process.getuid?.() || (state.mode & 0o077) !== 0) throw new Error("State directory is not private and owned");
  return launch;
}

export function nativeEnvironment(launch: Launch): NodeJS.ProcessEnv {
  return {
    HOME: launch.stateDirectory, CODEX_HOME: launch.stateDirectory, CLAUDE_CONFIG_DIR: launch.stateDirectory,
    PATH: `${process.execPath.slice(0, process.execPath.lastIndexOf("/"))}:/usr/bin:/bin`,
    LANG: "C.UTF-8", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  };
}
