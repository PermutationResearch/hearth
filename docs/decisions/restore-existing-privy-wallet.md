# Restore the existing Hearth/Privy wallet

Decision (2026-11-01): restore the existing Hearth/Privy wallet identity and make it available in Hearth's wallet panel. Do not introduce a browser-wallet connection path, create a second embedded wallet, or treat a visual redesign as completion of this work.

Wallet ownership verification is separate from payment authority. The agent may propose a purchase; the person must approve its exact terms, and the wallet may only be used for the explicitly approved action. The user requires proof that a proposal cannot become a spend without valid, unused authorization and a journaled receipt. Do not equate an ownership signature, a payment proof, or a parsed merchant receipt with approval or verified settlement.

The existing broker contract describes approval and reservation before payment submission, with a settlement receipt recorded afterward. Its exact relationship to the user's required unused-receipt gate must be established by tests and evidence before claiming the requested boundary is satisfied. A previously qualified local test realm is not the current live Hearth installation.
