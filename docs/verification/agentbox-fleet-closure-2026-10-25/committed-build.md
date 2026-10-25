# Combined committed source build

Fleet source was committed at ecda44b779578b00d45d3470f6c40e3df5e34461. The first live-model defect was fixed at a31f8d12dabe93ea90ddfe456fe5093a545e6180. NixOS canonical Bash resolution was fixed at c47ec5c49c20229b0b537d95f12d6f3097c875d2. The final committed tree includes the other chat's committed wallet and console work through f34d9fb. Uncommitted PACT/Heartbox and native prompt changes in the shared checkout were preserved and excluded from this immutable qualification.

The isolated Linux checkout had no tracked or untracked source edits. Its only two initial dirty Rust files were verified byte-for-byte against c47ec5c before changing only that disposable checkout's index and checking out the commit. A first checkout refused the dirty files safely; no shared source was reset.

The release workspace build passed. A fresh exact-c47ec5c console build passed TypeScript and Vite; the initial sandboxed Vite attempt failed EPERM writing its existing dependency cache, and the authorized rerun passed, with the existing chunk-size warning. The final Linux release workspace build then embedded those matching assets and passed. The dedicated build waited on another chat's Cargo lock without interrupting it. Both build logs and all asset hashes are retained here. HEARTH_BUILD was the exact commit, CARGO_INCREMENTAL=0, one compiler job; only hearth-control used the existing opt-level=0 qualification override.

The final binary SHA-256 is a4e313a00fbb1e920b967ee9a331d710354b7d2fe6e3a8d0a31f99f0a175468a. The CLI SHA-256 is 4a2892296a293c8bfcb133575b807d3c3563c06ef505fc46b1595c270a8303d5. Immutable source bundles and binaries live outside disposable checkouts in /Volumes/HearthVM/abx-01a16eaa/closure-20261025/. Only the private qualification control unit was updated; no production deployment occurred.

The full workspace test compilation was earlier interrupted at the VM disk reserve before tests executed; it is not a passing full-suite command. Separate provider tests (46 passed), corrected home executor tests (5 passed, original deadlines), compiled integration groups and same-binary storage isolation are recorded independently.
