# Wallet providers

The default EIP-1193 provider is the browser wallet. `WalletRuntimeProvider` owns the selected provider for both ownership links and purchase handoffs. Its snapshot becomes inactive when the provider source, embedded account or embedded login changes. A returned MPP transfer hash still reaches its original purchase for accounting; an inactive x402 signature is discarded.

Set the public build variable `VITE_PRIVY_APP_ID` to offer an embedded wallet. The server must also opt in to the Privy console CSP; see the operator payment runbook. No app secret belongs in Vite configuration. The SDK is pinned and loaded only after the user chooses Embedded wallet. Signing in, creating an EOA, choosing an account/network, linking ownership and approving a purchase are separate explicit actions. Wallet authentication does not replace the Hearth account session.

Privy automatic wallet creation is off, external connectors are disabled, and wallet approval UI stays enabled. Login is email-only; the configured app should use Cloudflare Turnstile if CAPTCHA is enabled. hCaptcha, social OAuth, WalletConnect, smart accounts, sponsorship and delegated/server signing are not qualified by this integration.

Base, Base Sepolia, Tempo and Tempo Moderato have explicit RPC overrides. Networks switch only on the Use embedded account action. Supporting a chain in the SDK configuration does not establish live transaction compatibility. Actual Privy project/origin setup, ownership signatures, Base EIP-712 prompts, Tempo single-call transfers, funding, fees and live receipts remain qualification gates.

Official integration references:

- https://docs.privy.io/basics/react/setup.md
- https://docs.privy.io/basics/react/advanced/automatic-wallet-creation.md
- https://docs.privy.io/basics/react/advanced/configuring-evm-networks.md
- https://docs.privy.io/wallets/using-wallets/ethereum/ethereum-provider.md
- https://docs.privy.io/security/implementation-guide/content-security-policy.md

SDK pins: `@privy-io/react-auth 3.51.0`, `@privy-io/chains 0.6.1`, and UI `viem 2.56.5` (the payment helper keeps its independent pin). The four declared Solana build peers are required by the SDK shared entry point even though Solana runtime support is disabled here. The dependency install prints an upstream nested viem peer warning; it was not forced or overridden. TypeScript, the production bundle and fixture behavior checks are separate from actual wallet qualification.

Authentication readiness and wallet-list readiness are separate: login uses `usePrivy().ready`; creating/selecting accounts waits for `useWallets().ready`. Waiting for wallet accounts before offering login can deadlock an unauthenticated visitor.

Privy’s aggregate wallet readiness includes external connectors. Embedded readiness therefore follows the resolved authenticated user’s Ethereum/Privy linked metadata and actual matching connected-wallet objects. An empty resolved list permits explicit creation; linked metadata without its initialized object remains loading. Provider validity rechecks that metadata before signing.
