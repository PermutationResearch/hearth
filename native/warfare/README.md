# Warfare native helper

Local Warfare needs **no Apple Developer account, paid membership, or provisioning
profile**. Apple's Command Line Tools and a Mac with a Secure Enclave suffice.
Each Mac has its own P-256 enclave-protected key. Only CryptoKit's opaque,
enclave-encrypted handle is persisted; the raw private key is never exported.
Another Mac cannot unwrap the handle. Hearth synchronizes public keys separately.

## Build locally

```sh
bash scripts/build-warfare.sh /path/to/hearth-bin
```

The script installs `HearthWarfare.app` and a sibling `hearth-warfare` symlink,
seals the complete app with an ad-hoc signature, and strictly verifies integrity.
It uses no restricted entitlements. An existing installation is never overwritten:
stop its agent and deliberately move its bundle aside before upgrading. Keep the
state directory to retain the same device key.

An existing Apple identity may be supplied as the second argument for distribution
signing. That is optional and separate from local hardware use.

## State and authentication

The handle lives in `~/Library/Application Support/Hearth/Warfare`, outside the
public-key sync cache. The directory is owned by the current user, mode 0700,
and excluded from Time Machine backups. The handle is a mode 0600 regular file.
Symlinks, unsafe ownership or modes, extended ACL entries, hard links and invalid sizes are refused.
Concurrent initializations return one completely persisted identity without
replacing an existing handle. Never put this directory into a sync service.

The enclave key retains `WhenUnlockedThisDeviceOnly`, `privateKeyUsage` and
`userPresence`. Warfare creates and invalidates a fresh authentication context
for every signature; it does not cache an authenticated context. macOS may offer
Touch ID or its supported system authentication fallback. There is no software
private-key fallback.

This is a per-user filesystem boundary, not Keychain app isolation. Another process
as the same user could copy the handle and request enclave operations on this
Mac. The generation-time enclave policy still applies, but Warfare cannot control
that process's reuse of its own authenticated context.

`HEARTH_WARFARE_STATE_DIR` selects an absolute local directory for isolated tests
with the same checks and enclave policy. Old provisioned Keychain prototype keys
are not deleted or silently migrated.

## Interface

```sh
hearth-warfare init
hearth-warfare public-key
hearth-warfare agent --socket /short/owned/0700/directory/agent.sock
```

Initialization is idempotent; `public-key` never creates a key. Both print JSON
with an OpenSSH P-256 public-key line. The agent runs in the foreground and the
Hearth CLI starts it as needed. No global SSH configuration is changed.

The agent enumerates its public key and signs for matching raw or certified
identities. The SSH peer checks certificate trust. Unknown operations and flags
are refused. Requests are bounded to 256 KiB. Directory/socket ownership and modes
and peer UID are checked. Up to 16 clients read concurrently; signing alone is
serialized. SIGTERM/SIGINT stop and join workers and remove only the owned socket.
Existing or stale sockets are never blindly removed.

Forwarding is explicitly opt-in. Signatures remain on the originating Mac and
pass through its user-presence policy. There is no rotation/delete command yet.
Revocation does not erase local state; deliberate reprovisioning loses access to
the old identity and requires registering a new public key.

## Verification

```sh
swift run --package-path native/warfare warfare-protocol-checks
```

Checks use synthetic handle bytes and an ephemeral software signer through the
test seam. Production uses only the enclave. Hardware results separately state
whether authentication, cancellation and screen-lock behavior actually ran.

The former mandatory provisioning step was a storage-design mistake. Apple
confirms that CryptoKit handles can persist in files and are not inherently
bound to an App ID: [Apple DTS](https://developer.apple.com/forums/thread/786223).
The [CryptoKit initializer](https://developer.apple.com/documentation/cryptokit/secureenclave/p256/signing/privatekey/init(compactrepresentable:accesscontrol:authenticationcontext:))
defines the enclave key policy independently of the handle's storage location.
