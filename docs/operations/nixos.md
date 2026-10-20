# Hearth on NixOS

`deploy/nixos` is a flake with three NixOS modules:

- **`host`:** a Hearth host. It covers KVM and ZFS, the jail prerequisites,
  and the control plane's restricted key, plus scheduled snapshots and
  off-host replication.
- **`control`:** the control plane. It covers PostgreSQL with the runtime
  role and a serving login that owns nothing, WAL archiving with daily base
  backups, the hardened service and off-host copies.
- **`network`:** the private network between them: a WireGuard mesh
  configured here, or Tailscale. Host RPC (SSH) is open on that interface
  only.

`default` imports `host` and `control`. Each module imports `network`, and
each part is off until enabled.

```nix
{
  inputs.hearth.url = "git+https://example.org/you/hearth?dir=deploy/nixos";
  outputs = { nixpkgs, hearth, ... }: {
    nixosConfigurations.h1 = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        hearth.nixosModules.default
        ./hardware-configuration.nix
        {
          networking.hostId = "8425e349";            # ZFS needs it
          services.hearth.host = {
            enable = true;
            package = hearthPackage;                  # the built Hearth binaries
            controlPlaneKeys = [ "ssh-ed25519 AAAA… hearth-control" ];
            controlPlaneAddresses = [ "10.77.0.1" ];  # its key works from there only
            replication = { enable = true; target = "backup/hearth";
                            ssh = "replica@vault.example.org"; keepTarget = 0; };
          };
          services.hearth.network = {
            enable = true;
            address = "10.77.0.2/24";
            privateKeyFile = "/var/lib/hearth/wireguard.key";   # wg genkey, root 0600
            peers = [ { name = "control"; publicKey = "…";
                        endpoint = "control.example.org:51820"; allowedIPs = [ "10.77.0.1/32" ]; } ];
          };
        }
      ];
    };
  };
}
```

## What each module sets

**host**

- **Kernel and storage.** `boot.supportedFilesystems = [ "zfs" ]`, the
  `tun` and (on x86) KVM modules, and ZFS scrubbing. Create the pool once by
  hand: `zpool create hearth …`.
- **Binaries.**
  - `hearth-host` and a wrapper `hearth-host-env`, which loads
    `/etc/hearth/host.env`: pool, root, static Firecracker and jailer, jail
    UID/GID ranges, cgroup parent, and the filesystem appliance when given.
  - Static Firecracker and jailer from `pkgsStatic.firecracker`, of the
    same version.
- **Jail.** A `hearth.slice` with memory and task accounting as the jail's
  cgroup-v2 parent, plus root-owned state and jail directories.
- **The control plane's key.** root's `authorized_keys` gets
  `restrict,from="…",command="…/hearth-host-env rpc"` for each control
  plane key.
- **sshd.** Keys only. With the private network it is reachable on that
  interface only.
- **Timers.** `hearth-snapshot-<class>` (hourly 24 and daily 14 by
  default) and, if enabled, `hearth-replicate`. The scripts come from
  `scripts/`, with their tools on their PATH.

**control**

- **PostgreSQL** with the database `hearth`, owner `hearth` and serving
  login `hearth_serve`. `pg_ident` lets the service's OS user connect as
  those two only. A oneshot creates `hearth_app` and grants it to
  `hearth_serve` ([database roles](database-roles.md)).
- **Config.** `control.toml` is generated: `database_url` uses
  `hearth_serve`, `owner_database_url` uses `hearth`, and everything else
  comes from `settings`.
- **`hearth-control.service`.** Migrate, then serve, with the same
  hardening as `deploy/systemd`, `TimeoutStopSec=30s` for the drain, and
  the state directory.
- **Recovery.**
  - WAL archiving through `hearth-wal-archive.sh`, encrypted with
    `backups.pitr.passphraseFile`.
  - Daily `hearth-pg-basebackup` and, if enabled, five-minute
    `hearth-offsite` copies ([recovery](recovery.md)).

**network**

- **WireGuard.** `networking.wireguard.interfaces.hearth0` with this node's
  address, private key file and peers, plus the UDP port.
- **Tailscale.** `services.tailscale.enable`.
- **Either way.** The ports the other modules ask for are opened on the
  private interface only.

## Refused configurations

Evaluation fails, with a message, when:

- ZFS lacks `networking.hostId`;
- no control-plane key is given;
- jail ID ranges overflow;
- WireGuard has no address, key file or peer, or the key file is in the Nix
  store;
- PITR has no passphrase file, or it is in the Nix store;
- `database_role` is set on top of the serving login.

## Checked, and not checked

```bash
nix eval "git+file://$PWD?dir=deploy/nixos#evalChecks.x86_64-linux" --json
```

- **Checked.** The command prints `{"checked":14,"failures":[],"ok":true}`
  when the example host and control configurations produce what the table
  above says, and a host missing its `hostId` and key is refused. It is run
  on aarch64 in the dev VM. Evaluation needs a git checkout, because the
  modules install `scripts/` from the repository.
- **Not checked.**
  - Nothing has been built or booted.
  - No NixOS VM test was run: the dev VM's user has no `/dev/kvm`, and the
    disk had about 3 GB free.
  - The jail settings (`hearth.slice` as cgroup parent, static
    Firecracker) still need a real host. `hearth-host` refuses to launch
    when its prerequisites are not met.
  - The flake does not build the Hearth binaries; `package` is yours to
    give.
