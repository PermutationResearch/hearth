import { MAX_PROOF_BYTES, verifyEoaWalletProof } from './wallet-proof.ts';

async function readProof(): Promise<unknown> {
  const chunks: Buffer[] = [];
  let bytes = 0;
  for await (const chunk of process.stdin) {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    bytes += buffer.length;
    if (bytes > MAX_PROOF_BYTES) return undefined;
    chunks.push(buffer);
  }
  return JSON.parse(Buffer.concat(chunks).toString('utf8'));
}

let valid = false;
try {
  valid = await verifyEoaWalletProof(await readProof());
} catch {
  // Malformed/bounded input is a rejected proof. Never print submitted proof material.
}
process.stdout.write(JSON.stringify({ valid }) + '\n');
