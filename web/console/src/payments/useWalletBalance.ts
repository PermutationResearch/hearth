import { useQuery } from "@tanstack/react-query";
import { balanceNetwork, isWalletAddress, readWalletBalance, type TokenBalance } from "./wallet-balance";
import type { WalletProvider } from "./types";

type EmptyStatus = "idle" | "loading" | "error" | "unsupported";
export type WalletBalanceState = { refresh: () => void } & ({ status: "ready" } & TokenBalance | { status: EmptyStatus; amount: null; symbol: null });

export function useWalletBalance(address: string | null, chainId: number | null, options: { provider?: WalletProvider; enabled?: boolean } = {}): WalletBalanceState {
  const account = isWalletAddress(address) ? address.toLowerCase() : null;
  const network = balanceNetwork(chainId);
  const enabled = options.enabled !== false && account !== null && network !== undefined;
  const query = useQuery({
    queryKey: ["wallet-token-balance", chainId, account],
    queryFn: ({ signal }) => {
      if (account === null || chainId === null) throw new Error("Wallet selection is missing.");
      return readWalletBalance(account, chainId, { signal, provider: options.provider });
    },
    enabled, retry: false, staleTime: 30_000, refetchOnWindowFocus: false, refetchOnReconnect: false,
  });
  const refresh = () => { if (enabled) void query.refetch(); };
  const empty = (status: EmptyStatus): WalletBalanceState => ({ status, amount: null, symbol: null, refresh });
  if (options.enabled === false || !address || chainId === null) return empty("idle");
  if (!network) return empty("unsupported");
  if (!account) return empty("error");
  if (query.isPending || query.isFetching) return empty("loading");
  if (query.isError) return empty("error");
  return { status: "ready", ...query.data, refresh };
}
