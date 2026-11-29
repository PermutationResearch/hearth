import type { Purchase, WalletInstruction, WalletProvider } from "./types";

const ADDRESS_PATTERN = /^0x[0-9a-f]{40}$/i;
const UNITS_PATTERN = /^(0|[1-9][0-9]*)$/;
const HASH_PATTERN = /^0x[0-9a-f]{64}$/i;
const ZERO_HEX_PATTERN = /^0x0+$/i;
const HEX_PATTERN = /^0x[0-9a-f]+$/i;
const TRANSFER_DATA_PATTERN = /^0x95777d59[0-9a-f]{192}$/i;
const DEADLINE_PATTERN = /^(0x[0-9a-f]+|[0-9]+)$/i;
const SIGNATURE_PATTERN = /^0x[0-9a-f]{130}$/i;

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);
const address = (value: unknown): value is string => typeof value === "string" && ADDRESS_PATTERN.test(value);
const sameAddress = (a: unknown, b: unknown) => address(a) && address(b) && a.toLowerCase() === b.toLowerCase();
const units = (value: unknown): value is string => typeof value === "string" && UNITS_PATTERN.test(value);
const transferTypes = [
  { name: "from", type: "address" }, { name: "to", type: "address" }, { name: "value", type: "uint256" },
  { name: "validAfter", type: "uint256" }, { name: "validBefore", type: "uint256" }, { name: "nonce", type: "bytes32" },
];
const validTransferTypes = (value: unknown) => Array.isArray(value) && value.length === transferTypes.length
  && value.every((field, index) => record(field) && Object.keys(field).every(key => key === "name" || key === "type")
    && field.name === transferTypes[index].name && field.type === transferTypes[index].type);

/** Compare the visible consent with the response that arms its wallet action. */
export function consentSnapshot(p: Purchase): string {
  const q = p.quote;
  return JSON.stringify([p.id, p.thread_id, p.service_id, p.mode, p.protocol, p.wallet_id, p.wallet_address.toLowerCase(), p.chain_id,
    q && [q.protocol, q.requestDigest, q.offerDigest, q.network, q.asset.toLowerCase(), q.recipient.toLowerCase(), q.amount, q.expiresAt], p.retail]);
}

function checkInstruction(purchase: Purchase): WalletInstruction {
  const q = purchase.quote, instruction = purchase.signing;
  if (!q || !instruction) throw new Error("This purchase has no fresh wallet instruction. Refresh its status; do not pay again.");
  if (!Number.isSafeInteger(purchase.chain_id) || purchase.chain_id <= 0 || q.protocol !== purchase.protocol || q.network !== `eip155:${purchase.chain_id}`
    || !units(q.amount) || !address(q.asset) || !address(q.recipient) || !address(purchase.wallet_address)
    || !Number.isSafeInteger(q.expiresAt) || q.expiresAt <= Math.floor(Date.now() / 1000)) throw new Error("The quote is invalid or expired. Request a new quote.");
  if (!Array.isArray(instruction.params)) throw new Error("Invalid wallet payment parameters.");
  const mismatch = () => { throw new Error("Wallet instruction differs from the approved purchase terms."); };
  if (instruction.method === "eth_signTypedData_v4") {
    if (purchase.state !== "approved") throw new Error("Payment signature has not been approved by Hearth.");
    if (purchase.protocol !== "x402" || instruction.broadcasts || instruction.params.length !== 2
      || !sameAddress(instruction.params[0], purchase.wallet_address) || typeof instruction.params[1] !== "string") return mismatch();
    let data: unknown;
    try { data = JSON.parse(instruction.params[1]); } catch { return mismatch(); }
    if (!record(data) || data.primaryType !== "TransferWithAuthorization" || !record(data.domain) || !record(data.message) || !record(data.types)) return mismatch();
    const { domain, message, types } = data;
    if (Number(domain.chainId) !== purchase.chain_id || !sameAddress(domain.verifyingContract, q.asset)
      || !sameAddress(message.from, purchase.wallet_address) || !sameAddress(message.to, q.recipient)
      || message.value !== q.amount || !units(message.validBefore) || BigInt(message.validBefore) > BigInt(q.expiresAt)
      || BigInt(message.validBefore) <= BigInt(Math.floor(Date.now() / 1000)) || !units(message.validAfter)
      || BigInt(message.validAfter) > BigInt(Math.floor(Date.now() / 1000)) || typeof message.nonce !== "string" || !HASH_PATTERN.test(message.nonce)
      || !validTransferTypes(types.TransferWithAuthorization)) return mismatch();
    return instruction;
  }
  if (instruction.method === "eth_sendTransaction") {
    if (purchase.state !== "submitted") throw new Error("Payment transfer has not been durably armed by Hearth.");
    const tx = instruction.params[0];
    if (purchase.protocol !== "mpp" || !instruction.broadcasts || instruction.params.length !== 1 || !record(tx)
      || !Object.keys(tx).every(key => ["from", "to", "data", "value", "chainId", "validBefore"].includes(key))
      || !sameAddress(tx.from, purchase.wallet_address) || !sameAddress(tx.to, q.asset)
      || typeof tx.value !== "string" || !ZERO_HEX_PATTERN.test(tx.value) || typeof tx.chainId !== "string"
      || !HEX_PATTERN.test(tx.chainId) || BigInt(tx.chainId) !== BigInt(purchase.chain_id)
      || typeof tx.data !== "string" || !TRANSFER_DATA_PATTERN.test(tx.data)) return mismatch();
    const recipient = `0x${tx.data.slice(34, 74)}`;
    const amount = BigInt(`0x${tx.data.slice(74, 138)}`);
    if (!sameAddress(recipient, q.recipient) || amount !== BigInt(q.amount)) return mismatch();
    if (tx.validBefore !== undefined && (typeof tx.validBefore !== "string" || !DEADLINE_PATTERN.test(tx.validBefore)
      || BigInt(tx.validBefore) > BigInt(q.expiresAt) || BigInt(tx.validBefore) <= BigInt(Math.floor(Date.now() / 1000)))) return mismatch();
    return instruction;
  }
  throw new Error("Unsupported wallet payment action.");
}

/** No effect occurs until a fresh approval response has matched the visible consent. */
export async function invokePurchaseWallet(purchase: Purchase, consent: string, provider: WalletProvider, active: () => boolean) {
  if (consentSnapshot(purchase) !== consent) throw new Error("Approved purchase terms changed. Review a new quote before paying.");
  const instruction = checkInstruction(purchase);
  const accounts = await provider.request({ method: "eth_accounts" });
  const chain = await provider.request({ method: "eth_chainId" });
  if (!active()) throw new Error("The payment view changed. Refresh purchase status before continuing.");
  if (!Array.isArray(accounts) || !sameAddress(accounts[0], purchase.wallet_address)) throw new Error("Connected wallet account differs from the linked payer. Select the quoted account and request a new quote.");
  if (typeof chain !== "string" || !HEX_PATTERN.test(chain) || BigInt(chain) !== BigInt(purchase.chain_id)) throw new Error("Connected wallet network differs from the quote. Switch networks and request a new quote.");
  // Recheck after asynchronous wallet lookups, immediately before opening its approval.
  checkInstruction(purchase);
  const proof = await provider.request({ method: instruction.method, params: instruction.params });
  // A completed broadcasting action is already an external effect. Navigation
  // cannot discard its known hash; the caller must submit it for accounting.
  if (!active() && !instruction.broadcasts) throw new Error("The payment view changed. Refresh purchase status before continuing.");
  if (typeof proof !== "string" || !(instruction.broadcasts ? HASH_PATTERN : SIGNATURE_PATTERN).test(proof)) throw new Error("Wallet returned an unsupported payment proof. Refresh purchase status before continuing.");
  return instruction.broadcasts ? { transaction_hash: proof } : { signature: proof };
}
