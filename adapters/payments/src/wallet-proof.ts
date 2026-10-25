import { isAddress, isHex, verifyMessage } from 'viem';

export const MAX_PROOF_BYTES = 16_384;

/** Verifies an EIP-191 EOA proof offline; it grants no account or spending authority. */
export async function verifyEoaWalletProof(input: unknown): Promise<boolean> {
  if (!input || typeof input !== 'object') return false;
  const proof = input as Record<string, unknown>;
  if (typeof proof.message !== 'string' || Buffer.byteLength(proof.message, 'utf8') > MAX_PROOF_BYTES
    || typeof proof.address !== 'string' || !isAddress(proof.address)
    || typeof proof.signature !== 'string' || !isHex(proof.signature)
    || ![130, 132].includes(proof.signature.length)) return false;
  try {
    // This standalone verifier recovers an EOA; no RPC or ERC-1271 contract lookup occurs.
    return await verifyMessage({ message: proof.message, address: proof.address, signature: proof.signature });
  } catch {
    return false;
  }
}
