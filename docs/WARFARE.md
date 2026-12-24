# Warfare

Warfare is Hearth's built-in SSH identity feature. Each Mac has its own P-256
Secure Enclave-protected key. Local use requires no Apple Developer account, paid
membership, or provisioning profile. Hearth synchronizes public keys, device names, fingerprints,
and revocation status through the signed-in person's control-plane account.
The private keys remain on the Macs that created them. A replacement Mac runs
initialization again and registers a new public key.

## Install and use

Build the Hearth CLI and control plane normally. Package the native helper beside
the CLI using [the native build and signing instructions](../native/warfare/README.md).
Hardware use needs macOS 13+, a Secure Enclave, and an interactive user session.
The normal build seals the local helper with an ad-hoc signature and uses no
restricted entitlements. Apple distribution signing is an optional separate path.

Upgrade the control-plane schema before starting the new control plane:

```sh
hearth-control --config /path/to/control.toml migrate
```

On each Mac, sign in to the same Hearth account and initialize its identity:

```sh
hearth login --server https://hearth.example
hearth warfare init --device 'Work MacBook'
hearth config ssh --install
hearth warfare sync
hearth ssh myteam/dev
```

`init` creates the Mac's key if absent, registers its public key, enables Warfare
for this CLI configuration, and writes Hearth's SSH config. SSH starts the local
agent when needed. The agent requires system authentication for each signature;
it does not cache an authenticated context. Touch ID and supported system
authentication fallback are controlled by macOS.

`warfare sync` also works on devices without an enclave: it downloads only public
inventory. It writes `warfare/keys.json` and active OpenSSH lines in
`warfare/public_keys`, under `$XDG_CONFIG_HOME/hearth` or `~/.config/hearth`.
It never adopts another device's signing identity. Register those public lines
with other servers as appropriate. Hearth machines use the existing five-minute
certificate flow, so each device's public key needs no guest `authorized_keys`
installation.

Once initialized, failure to access the Warfare key or agent makes Hearth SSH
fail. It never silently creates a software substitute. Existing installations
that have not opted into Warfare keep their existing SSH behavior.

## Local key storage

Only CryptoKit's encrypted `dataRepresentation` is saved, under
`~/Library/Application Support/Hearth/Warfare` in a 0700 directory with a 0600
handle file. Extended ACL entries and unsafe links, modes or ownership are refused.
The directory is excluded from Time Machine backups. The raw private
key is never exported; only this Mac's Secure Enclave can unwrap the handle.
This directory is separate from the public-key sync cache and must never be synced.

The enclave key retains `privateKeyUsage`, `userPresence`, and
`WhenUnlockedThisDeviceOnly` access control. Warfare uses a fresh authentication
context for every signature. Another process running as the same user could copy
the handle and request enclave operations on this Mac; the file is not an
app-specific Keychain boundary. Its generation-time enclave access policy still
applies. Do not treat possession of the handle as permission to bypass user
presence or claim that another process must follow Warfare's context-reuse policy.

`HEARTH_WARFARE_STATE_DIR` selects an explicit absolute local directory for isolated
hardware tests. It does not disable filesystem or enclave checks. Existing keys
from the old provisioned Keychain prototype are preserved and not migrated
implicitly.

## GitHub

With an authenticated `gh` CLI authorized to manage your account's SSH keys:

```sh
hearth warfare sync --github
```

This explicitly reconciles the current Hearth account's public inventory with
the GitHub account signed into `gh`. Check that these are the intended accounts.
It adds missing active keys, deduplicates existing key material regardless of
comments, and removes revoked keys only when their exact Warfare title and public
key match. Public keys registered independently are never deleted. Failures are
reported; changes that succeeded before a failure remain and a retry reconciles
them. This is an explicit sync command, not a background service.

For GitHub SSH, select this Mac's public key and agent in your SSH configuration:

```sshconfig
Host github.com
    IdentityAgent ~/.config/hearth/warfare/agent.sock
    IdentityFile ~/.config/hearth/warfare/device.pub
    IdentitiesOnly yes
```

Adjust paths when using `XDG_CONFIG_HOME`. `hearth warfare agent` runs the agent
in the foreground; Hearth SSH/config commands also start it automatically.
GitHub registration alone does not change your global SSH agent settings.

## Forwarding

After installing Hearth's SSH config, forwarding can be requested per connection:

```sh
ssh -A dev.myteam.hearth
```

The originating Mac performs every signature and still requires authentication.
Forwarding grants the remote session access to request signatures while the
connection is open; enable it for hosts you trust. Warfare does not enable it
globally or copy its private key onto the guest.

## Device loss and revocation

```sh
hearth warfare list
hearth warfare revoke <device-key-id>
hearth warfare sync --github
```

Revocation retains a tombstone and blocks subsequent Hearth certificate requests
for that person's registered key. Certificates already issued remain valid for
up to five minutes; existing SSH sessions remain open. Independently registered
keys must be removed from other services separately. This does not revoke the
person's OIDC sessions or prevent them from registering a different key.

Device names and hardware provenance are self-reported; the control plane does
not attest enclave storage. It validates the actual P-256 public key. Only the
native helper generates and uses the hardware key.

Initialization is idempotent and cannot restore a revoked key. This initial
implementation has no key-rotation command: reprovisioning a revoked identity on
the same Mac requires an explicit operator-managed device-key reset, followed by a
new initialization and service registration. Removing the local handle loses
access to that identity; it is not a routine troubleshooting step.

## Verification

```sh
swift run --package-path native/warfare warfare-protocol-checks
cargo test -p hearth-cli --test warfare_sync
HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres' \
  cargo test -p hearth-control --test it_access warfare::
```

The native checks use an ephemeral software signer through a test seam; production
uses only the enclave. Hardware qualification needs operator verification of key
persistence, per-signature authentication, cancellation, locked-device refusal,
and SSH/forwarding on real hardware. No production key, remote account, or running
control plane is changed by these tests.
