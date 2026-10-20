> Historical report: the Apple-provisioning dependency below belonged to the original Keychain-backed prototype. Local Warfare now uses an enclave-encrypted, owner-only handle and needs no Apple membership. See [the current local hardware report](warfare-local-hardware-2026-10-18.md).

# Warfare macOS packaging and hardware preflight — October 18, 2026

Status: **blocked on Apple signing assets**. The Mac reports zero matching or
valid code-signing identities in its current Keychain search list. Neither
standard user provisioning-profile directory exists. The user has been asked
for an existing identity and profile/entitlements paths.

This run used this Mac only. No fcnest command was issued, so no VM window was
requested or consumed. No Keychain item, enclave key, private signature,
GitHub registration, or existing installation was created or changed.

## Verified on this Mac

| Check | Result |
| --- | --- |
| Platform | macOS 26.5.1 (25F80), arm64, Command Line Tools |
| Release helper and app package build | Passed |
| `SecureEnclave.isAvailable` | `true` |
| `LAContext.canEvaluatePolicy(.deviceOwnerAuthentication)` | `true`, error code 0; no authentication requested |
| Read-only Warfare public-key lookup | Exit 1, `No Warfare key exists on this Mac. Run hearth warfare init first.` |
| Original development bundle verification | Failed, `code has no resources but signature indicates they must be present` |
| Fixed development bundle verification | Passed, `codesign --verify --strict` |
| Modified-copy Info.plist integrity test | Rejected by `codesign --verify --strict`, as expected |
| Build script syntax | Passed, `bash -n` |
| Actual signature | Ad-hoc, `TeamIdentifier=not set`; no provisioning profile |
| Apple-provisioned package | Not built: signing assets unavailable |
| Key enrollment, persistence across processes and restarts | Not run |
| Authentication per signature, cancellation and locked-device refusal | Not run |
| Real enclave SSH and forwarded-agent authentication | Not run |
| Commit and pre-push hooks | Skipped; no commit or push |

The packaging fix explicitly seals the complete development bundle with an
ad-hoc signature and strictly verifies the bundle in both build modes. This
repairs integrity verification; it does not authorize restricted entitlements
or substitute for Apple-provisioned signing.

The availability probe and a read-only absent-key result establish neither
successful enrollment nor the exact error an unprovisioned enrollment would
produce. The production key store and its policies were not changed.

## Assets needed to finish

1. A valid Apple code-signing certificate **with its private key available in
   Keychain**: Apple Development for a permitted local development profile, or
   the appropriate Developer ID identity for distribution.
2. A matching macOS provisioning profile authorizing the app identifier and
   Keychain access group. A development profile must permit this Mac.
3. A matching entitlements plist with an explicit
   `com.apple.application-identifier` and authorized Keychain access group.

Private keys and passwords must not be pasted into chat. Provide identity names
and local profile/entitlements paths after the assets are installed. Keep the
application identity and access group stable so an update retains key access.

Resume signing with a new installation directory:

```sh
bash scripts/build-warfare.sh /path/to/hearth-bin \
  'YOUR INSTALLED SIGNING IDENTITY' \
  /path/to/profile.provisionprofile /path/to/warfare.entitlements
```

After inspecting the embedded profile and actual signed entitlements, run
hardware enrollment, compare the public key across independent helper runs,
restart the agent, and require separate user authentication for two OpenSSH
signatures. Then verify cancellation recovery, refusal while locked, and a
real SSH/forwarded-agent connection. These interactive gates remain unverified;
no release readiness is claimed.

Apple's [Mac Keychain requirements](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains)
explain the profile-authorized access-group entitlements and app bundle
requirement. The preserved JSON receipt records the executed commands, return
codes, signature metadata and executable SHA-256.
