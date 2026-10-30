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
export interface McpPeer { protocolVersion?: string; capabilities: Record<string, unknown>; request(method: string, params: unknown, options?: {signal?: AbortSignal}): Promise<unknown>; notify(method: string, params: unknown): void }
export interface Harness { tools: unknown[]; call(name: string, args: unknown, context?: {signal?: AbortSignal; peer?: McpPeer}): Promise<unknown>; close(): Promise<void> }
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
export interface AskChoiceInput { question: string; options: string[]; recommended?: string; allow_other?: boolean }
export interface AskChoiceResult { status: 'chosen' | 'answered' | 'declined' | 'cancelled' | 'timed_out' | 'ask_in_chat'; choice: string | null; answer: string | null; question: string; options: string[]; instruction: string | null }
export const askChoiceTool: { name: 'ask_choice'; description: string; inputSchema: Record<string, unknown>; outputSchema: Record<string, unknown> };
export function askChoice(args: AskChoiceInput, options?: { peer?: McpPeer; signal?: AbortSignal; timeout?: number }): Promise<AskChoiceResult>;
export function canShowCard(peer?: McpPeer): boolean;
export function choiceForm(ask: { question: string; options: string[]; recommended?: string; allowOther: boolean }, protocolVersion?: string): Record<string, unknown>;
export function answerForm(ask: { question: string }, protocolVersion?: string): Record<string, unknown>;
export const OTHER: string;
export function createAskHarness(options?: { timeout?: number; stateDir?: string; approvalTtlMs?: number; opener?: string }): Harness;
export interface PaymentIntentInput { amount: string; asset: string; network: string; recipient: string; recipient_label?: string; memo?: string; expires_in_seconds?: number }
export interface PaymentIntent { amount: string; asset: string; network: string; recipient: string; recipient_label: string | null; memo: string | null }
export interface PaymentApprovalResult { status: 'approved' | 'rejected' | 'declined' | 'cancelled' | 'expired' | 'unavailable'; approval_id: string; expires_at: string; instruction: string }
export const paymentApprovalTool: { name: 'request_payment_approval'; description: string; inputSchema: Record<string, unknown>; outputSchema: Record<string, unknown> };
export function checkIntent(args: unknown): { intent: PaymentIntent; ttlSeconds: number };
export class ApprovalJournal { constructor(directory: string); entries(): Promise<Record<string, unknown>[]> }
export class ApprovalDesk { constructor(options: { directory: string; ttlMs?: number }); shutdown(): Promise<void> }
export function requestPaymentApproval(args: PaymentIntentInput, options: { peer?: McpPeer; signal?: AbortSignal; desk: ApprovalDesk; opener?: string }): Promise<PaymentApprovalResult>;
export function redeemReceipt(directory: string, approvalId: string, intent: PaymentIntentInput, options?: { now?: Date }): Promise<{ approval_id: string; intent_hash: string; intent: PaymentIntent }>;
