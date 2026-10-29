/** Helpers for checking data received from the control plane. */
export function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

export function nullableString(value: unknown): boolean {
  return value === null || typeof value === "string";
}
