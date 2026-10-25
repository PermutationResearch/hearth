# Unpaid live payment preflight

From `adapters/payments`, with Node 24 and the pinned dependencies installed:

```sh
npm run qualify:preflight -- --manifest /path/to/services.json --out /path/to/report.json
```

The manifest uses the existing broker service fields:

```json
{
  "wallet_address": "0x0000000000000000000000000000000000000001",
  "services": [
    {
      "service": {
        "id": "vendor-search",
        "name": "Vendor search",
        "mode": "direct",
        "protocol": "x402",
        "network": "eip155:8453",
        "asset": "<token contract>",
        "recipient": "<vendor recipient>",
        "max_amount": "10000",
        "url": "https://vendor.example/search",
        "transport": "http",
        "method": "POST",
        "rpc_url": "https://rpc.example"
      },
      "args": { "query": "unpaid protocol qualification" }
    }
  ]
}
```

Replace placeholder terms with the vendor's actual offer. Up to eight services and a 1 MiB manifest are accepted. HTTPS is required. Direct entries with `headers_env` are refused before any network request: an ordinary account-billed API key could incur usage even without a protocol payment. Use a published unauthenticated 402 endpoint for direct discovery. The CLI has no loopback or payment-operation flag. Tests may explicitly enable loopback through the module API.

Only a public wallet address may be supplied. Omitting `wallet_address` uses the inert `0x000…0001` sentinel and labels it accordingly. Neither a supplied address nor an unsigned offer qualifies ownership, browser wallet behavior or settlement. No seed phrase, private key or wallet connection is accepted.

The command checks the configured RPC chain ID and presence of token contract code, then runs the fixed production helper with only `op: prepare`. The helper is supervised and joined, has a 55-second internal deadline and a 60-second parent limit; the preparation/RPC phase has a three-minute cancellation limit after module loading and source fingerprinting. Network reads have 15-second timeouts. SIGINT/SIGTERM cancel and join the active helper. No signing, approval, proof submission, paid retry, execution or fulfillment is available through this command.

The report contains public quote terms and the declared wallet method, never signing parameters, private prepared material, resolved credentials or vendor arguments. Source hashes identify the tool/helper source used; a Git commit alone does not attest a dirty checkout. Exit 0 means every unsigned preparation succeeded; 1 means at least one service was blocked; 2 means malformed input or command failure.

For retail services, preparation checks pricing and local credential configuration. It does **not** contact the upstream account, validate resale permission, test facilitator settlement, or prove that paid access will be delivered. Contract-code presence is not token-interface or asset-security qualification. Every report explicitly leaves wallet ownership, facilitator, upstream access and financial settlement unqualified.

Some live vendors advertise payment modes or rotating recipients outside the configured policy. A blocked offer is evidence to investigate vendor terms; it is not permission to broaden the payer policy. Preparing an offer does not create a durable broker purchase, and the resulting quote must not be used as a payment instruction.

Local verification (uses loopback fixtures and fabricated RPC code, not live settlement):

```sh
node --test tests/preflight.test.ts
npm run typecheck
```
