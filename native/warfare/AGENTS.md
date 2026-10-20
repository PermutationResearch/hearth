# Local Warfare policy

- Local enclave SSH use must not require an Apple Developer subscription,
  provisioning profile, or restricted entitlement. Distribution trust is separate
  from local hardware operation.
- Persist only the enclave-encrypted CryptoKit handle in an owner-only local
  directory outside public-key sync. Never export a raw private key or silently
  replace a hardware key with a software key.
- Retain `privateKeyUsage`, `userPresence` and device-only accessibility policy.
  Use a fresh authentication context per signature. Claim hardware, cancellation
  and screen-lock checks only when executed.
- Evidence: the original Data Protection Keychain store returned -34018 on this
  Mac; local handle persistence, independent-process reload and an authenticated
  enclave signature succeeded without provisioning. See
  `../../docs/verification/warfare-local-hardware-2026-10-18.md`. Verify with
  `swift run --package-path native/warfare warfare-protocol-checks` from the repo.
