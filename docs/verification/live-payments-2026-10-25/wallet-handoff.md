# Embedded wallet handoff

Baseline509c35c plus owned UI working tree. Source-manifest.json identifies reviewed files. No original shared dependency edits, VM operations, commits, actual authentication, wallet creation, signature, transaction or deployment by this worker.

Optional lazy Privy3.51.0/chains0.6.1 with UIviem2.56.5. Kit8.5.0/system0.16.0/token0.18.0/memo0.16.0 are SDK build peers only; Solana runtime disabled. Install prints upstream nestedviem peer and deprecated MetaMask transitive warnings; no force/legacy/override flags. No npm audit run.

Shared EIP1193 selection for ownership and purchases. Explicit login/create/account/network actions; automatic creation off; external SDK connectors disabled; UI prompts on. CAPTCHA follows project. Four RPC overrides; SDK failure isolated from chat/draft. Both ownership/purchase prompt paths close only Payments visibility and restore within same mounted controller. KnownMPP hashes remain accountable after provider changes; inactivex402 signatures discarded. Auth readiness is separate from wallet-list readiness; login is not blocked by uninitialized accounts.

Final checks:336 console tests in40files;41 focused in3files; app+E2E TypeScript; configured public-AppID production build; all15 existing guard removals caught. Four intended public RED proofs: selected-provider binding, stale session rejection, login readiness, amount guard. Amount test originally built a second independently timed quote; a deterministic1-second secondary expiry mismatch masked removed amount validation. The corrected test clones current recorded terms and changes amount only. Raw mask and RED logs retained.

Initial build failed21 missing optional-peer exports; final passed after declaring four build peers. Existing >500k chunk warning and jsdom canvas notices remain. Early lazy SDK test wait and RPC override-field assertions were corrected. Parent's first actualSDK browser run exposed the readiness problem and remains a separate gate after our rebuild.

Configured build:/private/tmp/hearth-privy-console-dist; supplied publicAppID is build environment only, no source/env-file secret. Parent owns actualSDK+CSP browser qualification. Live ownership, EIP712 signing, Tempo transactions, funds, vendor delivery and settlement are not qualified here.

Only private worktree node_modules symlink points to this persistent internal tree. External install attempts retained separately; their stopped processes were joined with exit137. Internal install succeeded in33s; adding four peers succeeded in7s. Tool source and logs contain no funded wallet material.
