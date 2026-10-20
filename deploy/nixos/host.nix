# A Hearth host: KVM and ZFS, the jail prerequisites `hearth-host` checks at
# every launch, the control plane's restricted key, and scheduled snapshots
# and replication of every machine disk. `hearth-host` is not a daemon: the
# control plane runs `hearth-host rpc` over SSH, one request per connection.
# `scriptsSrc` is the repository's scripts/ directory (the flake passes it).
{ scriptsSrc }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.hearth.host;
  net = config.services.hearth.network;
  inherit (lib) mkEnableOption mkIf mkOption types;
  scripts = pkgs.callPackage ./scripts.nix {
    src = scriptsSrc;
    zfs = config.boot.zfs.package;
  };
  env = {
    HEARTH_ROOT = cfg.stateDir;
    HEARTH_POOL = cfg.pool;
    HEARTH_FIRECRACKER = "${cfg.firecracker}/bin/firecracker";
    HEARTH_JAILER = "${cfg.firecracker}/bin/jailer";
    HEARTH_JAIL_BASE = cfg.jail.base;
    HEARTH_JAIL_UID_BASE = toString cfg.jail.uidBase;
    HEARTH_JAIL_GID_BASE = toString cfg.jail.gidBase;
    HEARTH_JAIL_CGROUP_PARENT = "hearth.slice";
    HEARTH_JAIL_MEMORY_OVERHEAD_MIB = toString cfg.jail.memoryOverheadMiB;
    HEARTH_JAIL_PIDS_MAX = toString cfg.jail.pidsMax;
  }
  // lib.optionalAttrs (cfg.filesystem != null) {
    HEARTH_FILESYSTEM_WORKER = cfg.filesystem.worker;
    HEARTH_FILESYSTEM_RUNNER = cfg.filesystem.runner;
    HEARTH_FILESYSTEM_APPLIANCE = cfg.filesystem.appliance;
    HEARTH_FILESYSTEM_UID = toString cfg.filesystem.uid;
    HEARTH_FILESYSTEM_GID = toString cfg.filesystem.gid;
  };
  envFile = pkgs.writeText "hearth-host.env" (
    lib.concatStrings (lib.mapAttrsToList (k: v: "${k}=${lib.escapeShellArg v}\n") env)
  );
  # What the control plane's key runs: hearth-host with this host's settings.
  hostEnv = pkgs.writeShellScriptBin "hearth-host-env" ''
    set -a
    . ${envFile}
    set +a
    exec ${cfg.package}/bin/hearth-host "$@"
  '';
  from = lib.optionalString (
    cfg.controlPlaneAddresses != [ ]
  ) ''from="${lib.concatStringsSep "," cfg.controlPlaneAddresses}",'';
in
{
  imports = [ ./network.nix ];

  options.services.hearth.host = {
    enable = mkEnableOption "a Hearth host";
    package = mkOption {
      type = types.package;
      description = "The Hearth binaries; `bin/hearth-host` is used.";
    };
    pool = mkOption {
      type = types.str;
      default = "hearth";
      description = "The ZFS pool holding images/ and machines/. Create it once by hand.";
    };
    stateDir = mkOption {
      type = types.str;
      default = "/var/lib/hearth";
    };
    firecracker = mkOption {
      type = types.package;
      default = pkgs.pkgsStatic.firecracker;
      defaultText = lib.literalExpression "pkgs.pkgsStatic.firecracker";
      description = "Static Firecracker and its jailer, of the same version.";
    };
    jail = {
      base = mkOption {
        type = types.str;
        default = "/srv/hearth-jail";
      };
      uidBase = mkOption {
        type = types.ints.between 65536 4294900000;
        default = 900000;
        description = "First of the UIDs reserved for jailed VMMs (one per address slot).";
      };
      gidBase = mkOption {
        type = types.ints.between 65536 4294900000;
        default = 900000;
      };
      memoryOverheadMiB = mkOption {
        type = types.ints.positive;
        default = 256;
      };
      pidsMax = mkOption {
        type = types.ints.positive;
        default = 128;
      };
    };
    filesystem = mkOption {
      type = types.nullOr (
        types.submodule {
          options = {
            worker = mkOption { type = types.str; };
            runner = mkOption { type = types.str; };
            appliance = mkOption { type = types.str; };
            uid = mkOption { type = types.ints.between 65536 4294900000; };
            gid = mkOption { type = types.ints.between 65536 4294900000; };
          };
        }
      );
      default = null;
      description = ''
        The libguestfs filesystem appliance (see `hearth-host --help`). Without
        it, image import, disk growth and account writes refuse to run.
      '';
    };
    controlPlaneKeys = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "The control plane's SSH public keys (`hearth-control key`). Each may only run `hearth-host rpc`.";
    };
    controlPlaneAddresses = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [ "10.77.0.1" ];
      description = "Where the control plane connects from; when set, its key is accepted from nowhere else.";
    };
    snapshots = mkOption {
      type = types.attrsOf types.ints.positive;
      default = {
        hourly = 24;
        daily = 14;
      };
      description = "Snapshot classes (also their calendar: hourly, daily, weekly) and how many of each to keep.";
    };
    replication = {
      enable = mkEnableOption "off-host replication of every disk (hearth-replicate.sh)";
      target = mkOption {
        type = types.str;
        example = "backup/hearth";
      };
      ssh = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "replica@vault.example.org";
      };
      keepTarget = mkOption {
        type = types.ints.unsigned;
        default = 14;
        description = "Restore points kept on the replica; 0 deletes nothing there.";
      };
      interval = mkOption {
        type = types.str;
        default = "*:0/15";
      };
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = config.networking.hostId != null;
        message = "services.hearth.host: ZFS needs networking.hostId.";
      }
      {
        assertion = cfg.controlPlaneKeys != [ ];
        message = "services.hearth.host: give the control plane's key in controlPlaneKeys.";
      }
      {
        assertion = cfg.jail.uidBase + 65536 < 4294967295 && cfg.jail.gidBase + 65536 < 4294967295;
        message = "services.hearth.host: the jail UID/GID ranges must fit below 2^32.";
      }
    ];

    boot.supportedFilesystems = [ "zfs" ];
    boot.kernelModules = [
      "tun"
    ]
    ++ lib.optionals pkgs.stdenv.hostPlatform.isx86 [
      "kvm-intel"
      "kvm-amd"
    ];
    services.zfs.autoScrub.enable = lib.mkDefault true;

    environment.systemPackages = [
      cfg.package
      hostEnv
      cfg.firecracker
      config.boot.zfs.package
      scripts
    ];

    # Root-owned and not writable by anyone else, as the jailer requires.
    systemd.tmpfiles.rules = [
      "d ${cfg.stateDir} 0700 root root -"
      "d ${cfg.jail.base} 0755 root root -"
    ];
    # The cgroup-v2 parent for jailed VMMs, with memory and pids accounting.
    systemd.slices.hearth = {
      description = "Hearth machines";
      sliceConfig = {
        MemoryAccounting = true;
        TasksAccounting = true;
      };
    };

    services.openssh = {
      enable = true;
      # On the private network only, when there is one.
      openFirewall = !net.enable;
      settings = {
        PasswordAuthentication = false;
        KbdInteractiveAuthentication = false;
        PermitRootLogin = "prohibit-password";
      };
    };
    services.hearth.network.allowedTCPPorts = [ 22 ];
    users.users.root.openssh.authorizedKeys.keys = map (
      key: "restrict,${from}command=\"${hostEnv}/bin/hearth-host-env rpc\" ${key}"
    ) cfg.controlPlaneKeys;

    systemd.services =
      lib.mapAttrs' (
        class: keep:
        lib.nameValuePair "hearth-snapshot-${class}" {
          description = "Hearth ${class} snapshots of machine disks";
          after = [ "zfs.target" ];
          serviceConfig = {
            Type = "oneshot";
            ExecStart = "${scripts}/bin/hearth-snapshots.sh --pool ${cfg.pool} --class ${class} --keep ${toString keep}";
            NoNewPrivileges = true;
            PrivateTmp = true;
            UMask = "0077";
          };
        }
      ) cfg.snapshots
      // lib.optionalAttrs cfg.replication.enable {
        hearth-replicate = {
          description = "Hearth off-host replication of machine disks";
          after = [
            "zfs.target"
            "network-online.target"
          ];
          wants = [ "network-online.target" ];
          serviceConfig = {
            Type = "oneshot";
            ExecStart = lib.concatStringsSep " " (
              [
                "${scripts}/bin/hearth-replicate.sh"
                "--pool ${cfg.pool}"
                "--target ${cfg.replication.target}"
                "--keep-target ${toString cfg.replication.keepTarget}"
                "--status ${cfg.stateDir}/replication-status.json"
              ]
              ++ lib.optional (cfg.replication.ssh != null) "--ssh ${cfg.replication.ssh}"
            );
            NoNewPrivileges = true;
            PrivateTmp = true;
            UMask = "0077";
            Nice = 10;
            IOSchedulingClass = "idle";
          };
        };
      };
    systemd.timers =
      lib.mapAttrs' (
        class: _:
        lib.nameValuePair "hearth-snapshot-${class}" {
          wantedBy = [ "timers.target" ];
          timerConfig = {
            OnCalendar = class;
            RandomizedDelaySec = 120;
            Persistent = true;
          };
        }
      ) cfg.snapshots
      // lib.optionalAttrs cfg.replication.enable {
        hearth-replicate = {
          wantedBy = [ "timers.target" ];
          timerConfig = {
            OnCalendar = cfg.replication.interval;
            RandomizedDelaySec = 60;
            Persistent = true;
          };
        };
      };
  };
}
