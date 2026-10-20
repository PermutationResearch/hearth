import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";
import { hashFile, verifyBundle } from "./bundle.ts";

export const runtimeAdmissionSchema = z.strictObject({ manifestSha256: z.string().regex(/^[a-f0-9]{64}$/) });
// Publisher archive integrity and entry hashes were independently reviewed in
// docs/experiments/provider-registry-verification-2026-10-18/publisher-review.json.
// The whole binary digest pins the embedded guard; init names alone do not.
export const claudeArtifactSchema = z.strictObject({
  platform: z.literal("linux"), architecture: z.literal("arm64"),
  sdkVersion: z.literal("0.3.302"), runtimeVersion: z.literal("2.1.302"),
  runtimeSha256: z.literal("2bd4f4e5ed5cb09955b490098f745321cb5491e7ea8c752ba1e3bb010cdadb10"),
  packageSha256: z.literal("1f4a8eea732e9678f25f94fc7660888c9b6a58d7323bfc50bc4a84c5cda7e850"),
});
export const claudeInitializationSchema = z.object({
  claude_code_version: z.literal("2.1.302"), permissionMode: z.literal("default"),
  plugins: z.tuple([z.strictObject({ name: z.literal("cc-plugin-sec-default"), path: z.literal("builtin"), source: z.literal("cc-plugin-sec-default@builtin") })]),
});
const publisherFilesSchema = claudeArtifactSchema.pick({ runtimeSha256: true, packageSha256: true });

export async function verifyClaudeArtifact(root: string, admission: unknown): Promise<void> {
  const { manifestSha256 } = runtimeAdmissionSchema.parse(admission);
  const manifest = await verifyBundle(root, manifestSha256);
  const packagePath = join(root, "node_modules/@anthropic-ai/claude-agent-sdk/package.json");
  const files = publisherFilesSchema.parse({
    runtimeSha256: await hashFile(join(root, "node_modules/@anthropic-ai/claude-agent-sdk-linux-arm64/claude")),
    packageSha256: await hashFile(packagePath),
  });
  const pkg = z.object({ version: z.string(), claudeCodeVersion: z.string() }).parse(JSON.parse(await readFile(packagePath, "utf8")));
  claudeArtifactSchema.parse({
    ...files,
    platform: manifest.platform, architecture: manifest.architecture,
    sdkVersion: pkg.version, runtimeVersion: pkg.claudeCodeVersion,
  });
}
