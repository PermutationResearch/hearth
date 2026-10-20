import type { SessionNotification, StopReason, ToolKind } from "@agentclientprotocol/sdk";

export type TurnContext = {
  signal: AbortSignal;
  update(update: SessionNotification["update"]): Promise<void>;
  permission(nativeId: string, title: string, kind: ToolKind, input: Record<string, unknown>): Promise<boolean>;
};
export interface Backend {
  start(): Promise<void>;
  prompt(text: string, context: TurnContext): Promise<StopReason>;
  close(): Promise<void>;
}
