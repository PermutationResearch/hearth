# Planted keys cannot bypass certificates (2026-10-20)

Defect 1 of the [conformance review](../../reviews/architecture-conformance-2026-10-20.md):
guest sshd read every home's `~/.ssh/authorized_keys`, so a person, or an agent
running as them, could add a permanent key and skip five-minute certificates
and revocation.

## Fix

- `hearth-host` writes `/etc/ssh/sshd_config.d/00-hearth-keys.conf` at every
  start (`accounts::apply`) with `AuthorizedKeysFile /root/.ssh/authorized_keys`.
  It is named to sort first because sshd keeps the first value. Existing
  machines get it at their next start.
- NixOS guests (`images/nixos/guest.nix`): `authorizedKeysInHomedir = false`
  and `authorizedKeysFiles = lib.mkForce [ "/root/.ssh/authorized_keys" ]`.
- The operator key (root's file, written at create/clone) keeps working. sshd
  opens the file as the user logging in, so for anyone else it is unreadable.

## Results (aarch64 `fcnest`, OpenSSH on Ubuntu 24.04)

- `hearth-host` tests: 111 passed, including
  `accounts::every_start_limits_key_logins_to_roots_own_file`. A mutant without
  the write failed that test.
- Real sshd (`sshd-keys-check.sh`, disposable user, root-owned key directory,
  sshd on loopback ports 2297/2298, all removed afterwards):

  | sshd | login | result |
  |---|---|---|
  | without the drop-in | the person's own planted key | **accepted** (the defect) |
  | with the drop-in | the person's own planted key | refused |
  | with the drop-in | operator key, as the person | refused |
  | with the drop-in | operator key, as root | accepted |

  A first attempt kept the root key file under `/tmp`; StrictModes refuses key
  files below a world-writable directory, so the root login was refused too.
  Production uses `/root/.ssh`.
- NixOS: `nix eval` of the guest module in the pinned nixpkgs gives
  `authorizedKeysFiles = ["/root/.ssh/authorized_keys"]` and
  `authorizedKeysInHomedir = false`. Evaluating the whole `sshd_config` text
  fails with "cannot coerce null" for the original `guest.nix` too, so that
  check is not available outside an image build. No NixOS guest was booted.
