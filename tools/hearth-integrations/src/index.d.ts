export interface RunOptions { signal?: AbortSignal; executablePath?: string; timeout?: number; expectedPlanDigest?: string }
export interface Artifact { directory: string; digest: string; plan: IntegrationPlan; provenance: Provenance; files: string[]; client: unknown }
export interface Provenance { minter: string; createdAt: string; sourceUrls: string[] }
export interface IntegrationPlan { format: 'hearth.integration.v1'; id: string; description: string; origins: string[]; inputSchema: Record<string, unknown>; outputSchema: Record<string, unknown>; actions: Record<string, unknown>[] }
export function checkPlan(plan: unknown): IntegrationPlan;
export function compileCandidate(root: string, plan: IntegrationPlan, provenance: Provenance): Promise<Artifact>;
export function inspectArtifact(directory: string): Promise<Artifact>;
export function approvedArtifact(directory: string): Promise<Artifact>;
export function approveArtifact(directory: string, expectedDigest: string, operator: string): Promise<unknown>;
export function runArtifact(directory: string, input: unknown, options?: RunOptions): Promise<unknown>;
export function generateWrapper(plan: IntegrationPlan): string;
export function clientConfig(directory: string, id: string): unknown;
export interface Harness { tools: unknown[]; call(name: string, args: unknown, context?: {signal?: AbortSignal}): Promise<unknown>; close(): Promise<void> }
export function createMintHarness(options: {root: string; origins: string[]; executablePath?: string}): Harness;
export function createServedHarness(directory: string, options?: RunOptions): Promise<Harness>;
export function createMcpServer(harness: Harness, options?: {input?: unknown; output?: unknown; maxJobs?: number}): {close(): Promise<void>; done: Promise<void>};
export class IntegrationError extends Error { code: string; details: Record<string, unknown> }
export function diagnostic(error: unknown): {code: string; message: string; details: Record<string, unknown>};
export function checkSchema(schema: unknown, output?: boolean): unknown;
export function validateData(schema: unknown, input: unknown, code?: string): unknown;
export function checkAction(action: unknown, plan: IntegrationPlan): unknown;
export function checkRequest(url: string, method: string, origins: string[]): URL;
export const LIMITS: Readonly<Record<string, number>>;
export function callArtifact(directory: string, input: unknown, options?: { signal?: AbortSignal; timeout?: number }): Promise<unknown>;
