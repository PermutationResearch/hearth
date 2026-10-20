# NixOS modules, pi-durable and vsock (2026-10-20)

Conformance review "not built": a NixOS host configuration, private
networking (WireGuard/Tailscale), pi-durable, and vsock between guest and
host. Guides: [NixOS](../../operations/nixos.md), [durable state and
vsock](../../operations/durable-state-and-vsock.md).

## NixOS modules (`deploy/nixos`)

- **What exists.**
  - `host`, `control` and `network` modules, with packaged recovery
    scripts.
  - Example host and control configurations (`nixosConfigurations`).
  - `evalChecks`, 14 checks. They evaluate the examples and assert what
    they produce; a host missing `hostId` and its key must be refused.
- **Result.** `nix eval "git+file://…?dir=deploy/nixos#evalChecks.aarch64-linux"`
  printed `{"checked":14,"failures":[],"ok":true}` (nixpkgs 26.05, Nix
  2.35.3, in `fcnest`).
- **Mutants, each caught by name.**
  - SSH opened on the public firewall: "host: SSH only on the private
    interface".
  - The key's `from=` restriction dropped: "host: control plane key runs
    only hearth-host rpc, from its address".
- **Not done.**
  - Nothing built or booted.
  - No NixOS VM test: there is no `/dev/kvm` for the user, and about 3 GB
    of disk was free.
  - The Hearth package is not built by the flake.

## pi-durable (migration 30, `src/durable.rs`)

- **Tests.**
  - `tests/durable.rs`, 2/2 against a real sshd.
    - A file's size and SHA-256 are read as its owner, and follow edits and
      deletion; a directory is recognised.
    - The database row holds no contents.
    - Each check used a certificate marked `durable=<id>`.
    - A viewer may list but not record or check. A team admin, who may log
      in, may still not check someone else's reference, but may forget it.
    - Bad paths, unknown kinds, duplicates and someone else's thread are
      refused.
    - Recorded worktrees are listed.
  - Unit test for paths. Console `durable-state.test.tsx`, 2/2: the list,
    and check/forget on one's own references only.
- **Restore round trip.** The final backup smoke caught a schema mismatch
  after restore. The label `CHECK` used `BETWEEN` inside an `AND`, and
  PostgreSQL deparses that differently once dumped and restored: same
  meaning, different text. It was rewritten with plain comparisons, and
  `smoke-backup.sh` is 19/19 again.
- **Mutants, each red on its target test.**
  - anyone may check (survived at first: a viewer is refused earlier, so
    the test gained a team admin's check; red after);
  - viewers may remove;
  - any thread may be linked;
  - the hash never recorded.

## vsock

- **Host** (`hearth-host`).
  - Every boot's Firecracker config gets a `vsock` device, in the jail root
    when jailed.
  - `machine connect` and `rpc` with `connect <machine> 22` relay over
    Firecracker's handshake.
  - Tests:
    - `tests/vsock.rs`, 4/4, against a stand-in for Firecracker's socket:
      the handshake, both directions, an error when nobody listens, and
      only `connect <name> 22` accepted;
    - `net_and_config` (the vsock device in the config);
    - `jailed_launch` (the socket path inside the jail root).
- **Guest** (`images/nixos/guest.nix`). The `sshd-vsock.socket` unit has
  `ListenStream=vsock::22` and `Accept=true`, plus `sshd -i` per
  connection. Checked by evaluating the guest module.
- **Control plane.**
  - `HostRpc::connect` and `SshHostRpc` run `ssh host connect <machine> 22`.
  - With `guest_route = "host"`, tunnel tickets point at a loopback
    forwarder relayed through the host.
  - `tests/guest_route.rs`, 2/2: two connections through one ticket reach
    the guest via `connect <machine> 22`, and the forwarder ends with its
    ticket. The direct route is unchanged; `tunnel` stays 7/7.
- **Mutants, each red on its target.**

  | Mutant | Target |
  | --- | --- |
  | any port allowed | `vsock` |
  | no handshake | `vsock` |
  | route ignored | `guest_route` |
  | forwarder kept after close | `guest_route` |

## Not covered

- No machine boot with the vsock device. The CI kernel's vsock support is
  stated, not observed.
- No two-host deployment.
- Non-NixOS guest images have no vsock listener yet.
