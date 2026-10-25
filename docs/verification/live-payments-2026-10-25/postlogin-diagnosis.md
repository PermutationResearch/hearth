# Privy 3.51.0 post-login readiness diagnosis

Read-only inspection of Hearth at `2d3d076` plus the root agent's fixture-only working change. Root reported actual CUA state: authenticated wallet session with “Loading wallet accounts…” and no creation control for multiple minutes; root also found no CSP violation. This diagnosis did not interact with the browser, authenticate, create a wallet, sign, pay, run tests, change source or operate a VM.

## Causal chain in the locked SDK

1. `get-entropy-details-for-user-BoHuHklb.mjs` exports EVM `useWallets` (`w`). Its `ready` condition requires `areExternalConnectorsReady && hasResolvedInitialUser && walletProxy && (!userHasEmbeddedWallet || embeddedConnected)`.
2. `toViemAccount-BQS52mmk.mjs`, `ConnectorManager.initialize`, returns immediately when `externalWalletConfig.disableAllExternalWallets` is true. No connector is initialized and no `connectorInitialized` event is emitted.
3. `index-CaWn8tEz.mjs`, provider setup, sets the external-ready flag (`Qt(true)`) only in its `connectorInitialized` handler. Its 1.5-second fallback is also created inside that handler, so it cannot rescue the zero-event case.
4. Hearth deliberately disables all SDK external connectors, so aggregate `useWallets.ready` remains false. `WalletRuntime.tsx` gates creation/account selection on that aggregate flag; `PrivyBridge.tsx` also invalidates the active provider when it is false. The live post-login spinner matches this specific configuration failure.

Merely removing `disableAllExternalWallets` while retaining an empty wallet list is not a reliable fix: manager initialization can still produce zero connectors/events. Enabling a dummy external/null connector to force readiness would change the intended configuration rather than solve the embedded-only lifecycle.

## Public-API repair seam

Derive embedded-account readiness from authenticated SDK readiness, public `user.linkedAccounts` metadata, and matching actual `ConnectedWallet` objects returned by `useWallets.wallets`. The SDK's own embedded population effect is independent of aggregate readiness: it requires user and wallet proxy, filters `type === wallet`, `chainType === ethereum`, `walletClientType === privy`, `walletIndex !== null`, constructs the connected objects, then updates the embedded array. Matching those real objects therefore retains actual embedded/proxy initialization gating.

For an authenticated user with no linked embedded Ethereum account, explicit `useCreateWallet` is the supported seam; its implementation awaits `initializeWalletProxy` for up to 15 seconds and rejects duplicate existing embedded wallets unless additional creation is explicitly requested. Do not force the aggregate flag, import SDK internals, auto-create accounts, or widen the CSP. A linked account without its connected object must continue loading. Existing account selection must still await switchChain/getEthereumProvider and invalidate on real auth/account changes.

Regression cases: aggregate false + empty authenticated metadata permits explicit creation only; linked metadata without connected object keeps loading; metadata and connected object matched allows explicit selection even while aggregate external readiness stays false; auth/provider/session invalidation remains enforced. Source fingerprints are in `hearth-privy-postlogin-readiness-source.json`.
