# Warfare local Secure Enclave validation — 2026-10-18

The local Warfare helper now works on this Mac without Apple Developer enrollment,
a provisioning profile, or restricted entitlements. Paid enrollment was an erroneous
prerequisite introduced by the original Data Protection Keychain storage design.
No enrollment, purchase or Apple agreement was submitted by this work.

## Change and boundary

Persist only CryptoKit's opaque, enclave-encrypted representation in the current
user's `~/Library/Application Support/Hearth/Warfare`. The directory is 0700 and
excluded from Time Machine; the handle is a single-link regular 0600 file.
Reject symlinks, unsafe ownership/modes, extended ACL entries and invalid sizes.
Exclusive atomic publication preserves one identity across concurrent creators.
The raw private key remains protected by the originating Secure Enclave.

Keep `WhenUnlockedThisDeviceOnly`, `privateKeyUsage`, `userPresence`, and fresh,
invalidated authentication contexts for every signature. There is no software-key
fallback. This is per-user filesystem isolation: another process as the same user
can copy the encrypted handle and request operations on this Mac, subject to its
enclave policy. This is not Keychain per-app isolation, and Warfare cannot enforce
another process's authentication-context reuse policy. Public-key sync never
includes the handle. Existing prototype Keychain keys were not deleted or migrated.

Apple DTS confirms file persistence is supported and the representation is not tied
to an App ID: https://developer.apple.com/forums/thread/786223.

## Executed evidence

- Old design reproduced: an isolated Data Protection Keychain insertion returned
  **-34018**, on this Mac without signing entitlements.
- Actual enclave probe generated a hardware key, persisted only its wrapped handle,
  reconstructed the same public identity in a separate process, and verified a real
  authenticated P-256 signature. Disallowing authentication interaction failed with
  LocalAuthentication **-1004, User interaction is required**.
- Native protocol/filesystem checks: **14 passed, 0 failed**. Storage and protocol
  checks use synthetic handle data/software signing through the test seam, with no
  production-key access. Storage stub initially failed five checks; the extended
  ACL regression accepted four operations before its fix. Real `chmod +a everyone`
  grants retaining POSIX 0700/0600 were then rejected. The store did not strip ACLs;
  reads recovered after explicit fixture ACL removal. Concurrent child processes
  published one complete 65536-byte synthetic winner.
- Final production Swift build passed. The complete bundle was sealed locally with
  an **ad-hoc** signature; `codesign --verify --strict` passed before and after
  installation. This establishes integrity, not Apple distribution trust.
- The final helper initialized and reloaded one test identity across processes.
  A temporary **127.0.0.1-only SSH server** accepted a real SSH authentication using
  Warfare. An SSH-forwarded agent then signed an SSHSIG message; independent
  `ssh-keygen -Y verify` reported a good signature. Two signing operations ran with
  fresh contexts and interactive system authentication. Server/agent child processes
  were terminated and joined. Password authentication and TCP forwarding were off;
  `StrictModes yes` remained on. The fixture host key alone was a software key.
- The first SSH fixture failed before signing because its authorized-key file was
  under world-writable `/private/tmp`. Moving that public file under an owner-only
  home directory fixed the fixture without relaxing OpenSSH's checks.
- Installed `~/.local/bin/HearthWarfare.app` and the sibling `hearth-warfare` symlink.
  Installed executable bytes match the hardware-tested final package. Default
  initialization and independent `public-key` return the same newly created identity;
  state is 0700/0600. No global SSH configuration was changed.
- `bash -n scripts/build-warfare.sh` and `git diff --check` passed.
- HSM post-edit checks passed: shared-tree doctor reported 0 fatal/0 warning;
  agent red-squigglies passed. These are repository guards, not hardware qualification.
- Reclaimed 814788 KiB of inactive private Swift compiler caches after checking
  no open files. Source, evidence, installed helper and packaged releases remain.
  Coordinated release of Mac capacity with the other Hearth chats.

Sanitized machine-readable results: [warfare-local-hardware-2026-10-18.json](warfare-local-hardware-2026-10-18.json).
Temporary harness/probe source and logs remain under `/private/tmp/warfare-local-proof-01a150fc`
and `/private/tmp/warfare-local-hw-01a150fc`; opaque handles are never copied into this report.

## Remaining qualification

Screen-lock behavior and physical user-cancellation/retry were not run. The
interaction-denied probe is not a screen-lock test. Cross-Mac behavior was not
exercised. The local bundle is not Developer ID signed or notarized. Production
Hearth control-plane registration and GitHub public-key registration were not run;
this Mac has the native helper installed, not a newly installed Rust Hearth CLI.
No fcnest operation was used for this correction. Earlier Rust/control-plane test
results remain historical evidence in the earlier report and were not rerun here.
