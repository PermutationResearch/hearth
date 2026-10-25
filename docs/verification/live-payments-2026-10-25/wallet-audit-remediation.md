# Optional Privy dependency remediation assessment

No package, lockfile or installed dependency mutation was performed. The two source files remain byte-identical to the captured pre-assessment copies; hashes and exact constraints are in `hearth-wallet-audit-remediation-result.json`.

## Executed

- `npm audit fix --dry-run --ignore-scripts --fetch-retries=0 --fetch-timeout=20000 --json`: exit 1; **zero package-version changes**, same 31 affected package records (17 high, 14 moderate). The dry run listed reification bookkeeping for the private node_modules symlink; it did not propose any supported version change.
- Current registry `npm view <package> version --fetch-retries=0 --fetch-timeout=15000`: Privy React auth 3.51.0, API base 1.12.0, CDP SDK 1.60.0; all match installed versions. Zod3 version list queried read-only.
- Before/after package SHA-256 comparison: both unchanged.
- Initial sandbox queries failed DNS; their retry processes were explicitly terminated and joined (exit143), then the bounded network dry run above completed.

## Why no forced update

Privy3.51.0 pins api-base1.12.0 and WalletConnect Ethereum provider2.22.4. API base and CDP SDK require Zod^3.25.76 while the Zod advisory lists patched4.6.6. CDP additionally pins abitype1.0.6; query-string7.1.3 requires decode-uri-component^0.2.2. A major override would replace a dependency outside its declared API contract. `npm audit --force` suggests a Privy downgrade to3.6.1; that is not accepted as a supported remediation. No force, legacy-peer-deps, downgrade or advisory suppression was applied.

## Limits

The audit remains failing and requires explicit tracking. Five unique root advisory records expand to31 package records; severity labels on parent packages are transitive meta-vulnerabilities, not31 independent defects. Separate source/build reachability evidence is needed before describing a particular path as unreachable. No blanket such claim is made here.

No tests/typechecks/builds rerun: unchanged dependency graph and source do not justify repeating already-green checks. No wallet authentication, signature, payment, VM action, source commit or staging occurred in this assessment.

## Payment adapter followup

The payment adapter's production audit also fails: six high affected package records rooted in the same Zod advisory. Supported audit-fix dry run (`--dry-run --ignore-scripts --omit=dev --fetch-retries=0 --fetch-timeout=20000 --json`) exited1 with zero version changes and the same six findings. Package and lock SHA-256 values remained unchanged.

The currently published @x402/core, @x402/evm and @x402/mcp versions are all2.28.0; each requires Zod^3.24.2 and installs3.25.76. The root Zod4.6.7 is patched and satisfies mppx0.15.0's^4.6.5 requirement, but cannot satisfy those x402 Zod3 ranges. npm proposes incompatible downgrades (x4020.0.1 / mppx0.8.19); none was applied. The Node helper uses x402 parsing paths, so these findings are not dismissed as unused.

The small upstream remedy is an x402 release supporting patched Zod4.6.6+ or an audited compatible Zod3 backport. Once released, update exact x402 pins and rerun the protocol/payment tests. This read-only followup performed no additional tests, authentication, signatures, payments or VM actions.
