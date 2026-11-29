import type { WalletProvider } from "./types";

const ADDRESS_PATTERN = /^0x[0-9a-f]{40}$/i;
const TRAILING_ZEROES = /0+$/;
const HEX_PATTERN = /^0x[0-9a-f]+$/i;
const BALANCE_PATTERN = /^0x[0-9a-f]{1,64}$/i;

export const BALANCE_NETWORKS = [
  { id: 8453, rpc: "https://mainnet.base.org", asset: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", symbol: "USDC" },
  { id: 4217, rpc: "https://rpc.tempo.xyz", asset: "0x20c000000000000000000000b9537d11c60e8b50", symbol: "USDC.e" },
] as const;

export interface TokenBalance { amount: string; symbol: string }
export function balanceNetwork(chainId: number | null) { return BALANCE_NETWORKS.find(network => network.id === chainId); }
export function isWalletAddress(address: string | null): address is string { return typeof address === "string" && ADDRESS_PATTERN.test(address); }

/** Both supported tokens have six decimals. Preserve small balances and never imply a fiat valuation. */
export function formatTokenBalance(atoms: bigint): string {
  if (atoms < 0n) throw new Error("Invalid token balance.");
  const whole = atoms / 1_000_000n;
  const fraction = (atoms % 1_000_000n).toString().padStart(6, "0").replace(TRAILING_ZEROES, "").padEnd(2, "0");
  return `${whole.toLocaleString("en-US")}.${fraction}`;
}

/** Token reads through an active provider or a fixed public RPC; never signs or broadcasts. */
export async function readWalletBalance(address: string, chainId: number, options: { signal?: AbortSignal; fetcher?: typeof fetch; provider?: WalletProvider } = {}): Promise<TokenBalance> {
  const network = balanceNetwork(chainId);
  if (!network) throw new Error("Token balance is not supported on this network.");
  if (!isWalletAddress(address)) throw new Error("Invalid wallet address.");
  const rpcUrl = network.rpc;
  const signal = options.signal ? AbortSignal.any([options.signal, AbortSignal.timeout(12_000)]) : AbortSignal.timeout(12_000);
  const fetcher = options.fetcher ?? fetch;
  const provider = options.provider;
  async function rpc(method: "eth_chainId" | "eth_call", params: unknown[]) {
    signal.throwIfAborted();
    if (provider) {
      // EIP-1193 cannot cancel an in-flight read. Consume its eventual result
      // while allowing this selection's caller to finish on cancellation.
      const pending = Promise.resolve().then(() => { signal.throwIfAborted(); return provider.request({ method, params }); });
      let aborted!: () => void;
      const cancellation = new Promise<never>((_, reject) => {
        aborted = () => reject(signal.reason);
        signal.addEventListener("abort", aborted, { once: true });
        if (signal.aborted) aborted();
      });
      try {
        const result = await Promise.race([pending, cancellation]);
        signal.throwIfAborted();
        return result;
      } finally { signal.removeEventListener("abort", aborted); }
    }
    const response = await fetcher(rpcUrl, {
      method: "POST", credentials: "omit", headers: { "content-type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }), signal,
    });
    if (!response.ok) throw new Error("Token balance provider is unavailable.");
    const body: unknown = await response.json();
    signal.throwIfAborted();
    if (!body || typeof body !== "object" || "error" in body || !("result" in body)) throw new Error("Invalid token balance response.");
    return body.result;
  }
  const remoteChain = await rpc("eth_chainId", []);
  if (typeof remoteChain !== "string" || !HEX_PATTERN.test(remoteChain) || BigInt(remoteChain) !== BigInt(chainId)) throw new Error("Balance network does not match the selected wallet.");
  const result = await rpc("eth_call", [{ to: network.asset, data: `0x70a08231${address.slice(2).toLowerCase().padStart(64, "0")}` }, "latest"]);
  if (options.provider) {
    const currentChain = await rpc("eth_chainId", []);
    if (typeof currentChain !== "string" || !HEX_PATTERN.test(currentChain) || BigInt(currentChain) !== BigInt(chainId)) throw new Error("Balance network changed during the read.");
  }
  if (typeof result !== "string" || !BALANCE_PATTERN.test(result)) throw new Error("Invalid token balance response.");
  return { amount: formatTokenBalance(BigInt(result)), symbol: network.symbol };
}
