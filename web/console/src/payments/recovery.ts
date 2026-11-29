import type { Purchase } from "./types";

const HASH_PATTERN = /^0x[0-9a-f]{64}$/i;

/** A public on-chain reference, never an authorization signature or wallet command. */
export interface KnownTransfer { transaction_hash: string }
const validHash = (hash: unknown): hash is string => typeof hash === "string" && HASH_PATTERN.test(hash);
const key = (person: string, thread: string, purchase: string) => `hearth.mpp-transfer.v1:${JSON.stringify([person, thread, purchase])}`;

/** Refuse a new broadcasting action if its public result cannot survive a reload. */
export function requireTransferStorage() {
  const probe = "hearth.mpp-transfer.v1:storage-check";
  try {
    localStorage.setItem(probe, "");
    localStorage.removeItem(probe);
  } catch {
    throw new Error("This browser cannot save payment recovery data. Enable browser storage before paying.");
  }
}

export function rememberTransfer(person: string, thread: string, purchase: string, transfer: KnownTransfer) {
  if (!validHash(transfer.transaction_hash)) throw new Error("Invalid transfer reference.");
  localStorage.setItem(key(person, thread, purchase), JSON.stringify({ transaction_hash: transfer.transaction_hash }));
}

export function knownTransfer(person: string, thread: string, purchase: string): KnownTransfer | null {
  try {
    const raw = localStorage.getItem(key(person, thread, purchase));
    if (!raw || raw.length > 256) return null;
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object" || Array.isArray(value) || Object.keys(value).length !== 1 || !("transaction_hash" in value)
      || !validHash(value.transaction_hash)) return null;
    return { transaction_hash: value.transaction_hash };
  } catch { return null; }
}

export function transferAcknowledged(purchase: Purchase): boolean {
  return purchase.receipt != null || ["completed", "failed", "cancelled"].includes(purchase.state);
}

export function acknowledgeTransfer(person: string, thread: string, purchase: Purchase) {
  if (purchase.protocol !== "mpp" || !transferAcknowledged(purchase)) return;
  try { localStorage.removeItem(key(person, thread, purchase.id)); }
  catch { /* A recorded broker acknowledgement still prevents another payment. */ }
}
