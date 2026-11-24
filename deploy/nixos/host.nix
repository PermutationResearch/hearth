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
  # Native store paths, not an FHS environment or a view of the entire store.
  guestfs = pkgs.libguestfs.override { python3 = pkgs.python3; qemu = pkgs.qemu_kvm; };
  runner = pkgs.writeText "hearth-filesystem-runner.py" ''
    import sys
    sys.path.insert(0, "${guestfs}/${pkgs.python3.sitePackages}")
    ${builtins.readFile (scriptsSrc + "/hearth-filesystem-helper.py")}
  '';
  runtime = pkgs.closureInfo {
    rootPaths = [ pkgs.python3 guestfs pkgs.qemu_kvm ];
  };
  checkedWorker = pkgs.runCommand "hearth-static-filesystem-worker" {
    nativeBuildInputs = [ pkgs.python3 ];
  } ''
    worker=${cfg.package}/bin/hearth-fs-worker
    test -f "$worker" && test -x "$worker"
    python3 - "$worker" <<'PY'
    import os, struct, sys
    with open(sys.argv[1], "rb") as worker:
        header = worker.read(64)
        if len(header) != 64 or header[:6] != b"\x7fELF\x02\x01":
            raise SystemExit("hearth-fs-worker must be a static 64-bit little-endian ELF")
        offset = struct.unpack_from("<Q", header, 32)[0]
        size, count = struct.unpack_from("<HH", header, 54)
        if size < 56 or not 1 <= count <= 4096 or offset + size * count > os.fstat(worker.fileno()).st_size:
            raise SystemExit("invalid hearth-fs-worker program headers")
        for index in range(count):
            worker.seek(offset + index * size)
            if struct.unpack("<I", worker.read(4))[0] == 3:
                raise SystemExit("hearth-fs-worker must not use a host dynamic interpreter")
    PY
    mkdir -p "$out/bin"
    cp "$worker" "$out/bin/hearth-fs-worker"
  '';
  env = {
    PATH = lib.makeBinPath [ config.boot.zfs.package pkgs.iproute2 pkgs.nftables pkgs.openssh pkgs.util-linux pkgs.coreutils ];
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
    # Firecracker takes a drive's `discard` from v1.17.0 and refuses a config
    # file naming it before. nixpkgs 26.05's is 1.15.1.
    HEARTH_BLOCK_DISCARD = if lib.versionAtLeast (lib.getVersion cfg.firecracker) "1.17.0" then "1" else "0";
    HEARTH_FILESYSTEM_SYSTEMD_RUN = "${config.systemd.package}/bin/systemd-run";
    HEARTH_FILESYSTEM_SYSTEMCTL = "${config.systemd.package}/bin/systemctl";
    HEARTH_FILESYSTEM_PYTHON = "${pkgs.python3}/bin/python3";
    HEARTH_FILESYSTEM_HYPERVISOR = "${pkgs.qemu_kvm}/bin/qemu-system-${pkgs.stdenv.hostPlatform.qemuArch}";
    HEARTH_FILESYSTEM_MKNOD = "${pkgs.coreutils}/bin/mknod";
    HEARTH_FILESYSTEM_KILL = "${pkgs.coreutils}/bin/kill";
    HEARTH_FILESYSTEM_RUNTIME = "${runtime}/store-paths";
    HEARTH_FILESYSTEM_WORKER = "${checkedWorker}/bin/hearth-fs-worker";
    HEARTH_FILESYSTEM_RUNNER = toString runner;
    HEARTH_FILESYSTEM_APPLIANCE = if cfg.filesystem.appliance == null then "" else toString cfg.filesystem.appliance;
    HEARTH_FILESYSTEM_UID = toString cfg.filesystem.uid;
    HEARTH_FILESYSTEM_GID = toString cfg.filesystem.gid;
  };
  envFile = pkgs.writeText "hearth-host.env" (
    lib.concatStrings (lib.mapAttrsToList (k: v: "${k}=${lib.escapeShellArg v}\n") env)
  );
  # Written as text so evaluation alone can check it: a JSON string or array
  # of strings is also a valid TOML value.
  egressConfig = ''
    [egress]
    allow = ${builtins.toJSON cfg.egress.allow}
  ''
  + lib.optionalString (cfg.egress.resolver != null) ''
    resolver = ${builtins.toJSON cfg.egress.resolver}
  ''
  + lib.concatMapStrings (class: ''

    [[egress.class]]
    name = ${builtins.toJSON class.name}
    images = ${builtins.toJSON class.images}
    allow = ${builtins.toJSON class.allow}
    bytes_per_minute = ${toString class.bytesPerMinute}
  '') cfg.egress.classes;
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
      description = "The Hearth binaries: bin/hearth-host and a static 64-bit little-endian ELF bin/hearth-fs-worker are required.";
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
      type = types.submodule {
          options = {
            appliance = mkOption {
              type = types.nullOr types.package;
              default = null;
              description = "Pinned fixed libguestfs appliance with regular kernel/initrd/root files for this host architecture; mandatory. nixpkgs.libguestfs-appliance supports x86_64 only.";
            };
            uid = mkOption { type = types.ints.between 65536 4294900000; default = 800000; };
            gid = mkOption { type = types.ints.between 65536 4294900000; default = 800000; };
          };
        };
      default = { };
      description = ''
        Mandatory separate-kernel filesystem runtime. Python/libguestfs/QEMU and
        their read-only store closure are supplied natively; provide a pinned
        fixed appliance and a package containing the static trusted worker.
      '';
    };
    arcMaxMiB = mkOption {
      type = types.nullOr types.ints.positive;
      default = null;
      example = 16384;
      description = ''
        Upper bound for the ZFS ARC, in MiB. Unset, evaluation warns: the ARC
        grows into the memory guests are started with, and with no swap the
        kernel then kills a VMM. ZFS ignores a bound below its minimum
        (zfs_arc_min, by default 1/32 of RAM), so keep it above that.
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
    egress = {
      enable = mkEnableOption ''
        guest egress (docs/plans/guest-egress.md): the hearth-egress unit, a
        proxy and a resolver on each running machine's host-side address, and
        the TAP rules that let each guest reach only its own. Off, a host
        behaves exactly as without the feature
      '';
      allow = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "crates.io" "*.github.com" "registry.npmjs.org" ];
        description = "Host names guests may look up and reach through the proxy; `*.name` also matches every subdomain. A name not listed gets REFUSED from the resolver and 403 from the proxy. Empty refuses everything.";
      };
      resolver = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "192.0.2.53:53";
        description = "Where guests' DNS queries are forwarded; null uses the first nameserver in the host's /etc/resolv.conf.";
      };
      classes = mkOption {
        type = types.listOf (types.submodule {
          options = {
            name = mkOption { type = types.str; };
            images = mkOption {
              type = types.listOf types.str;
              description = "Image names, each exact or ending in `*`.";
            };
            allow = mkOption { type = types.listOf types.str; };
            bytesPerMinute = mkOption {
              type = types.ints.positive;
              default = 2147483648;
            };
          };
        });
        default = [ ];
        description = "Machines with their own list and budget, chosen by image, such as CI machines (docs/plans/github-actions-runner.md).";
      };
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
        assertion = cfg.filesystem.appliance != null;
        message = "services.hearth.host: filesystem.appliance must name a pinned fixed libguestfs appliance for this host architecture; no runnable default or host-parser fallback exists.";
      }
      {
        assertion = lib.versionAtLeast config.systemd.package.version "257";
        message = "services.hearth.host: filesystem isolation requires systemd 257+ and working PrivatePIDs; no sandbox downgrade is supported.";
      }
      {
        assertion = (cfg.filesystem.uid < cfg.jail.uidBase || cfg.filesystem.uid > cfg.jail.uidBase + 65535)
          && (cfg.filesystem.gid < cfg.jail.gidBase || cfg.filesystem.gid > cfg.jail.gidBase + 65535);
        message = "services.hearth.host: filesystem UID/GID must not overlap VMM identities.";
      }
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
      {
        # Firecracker's production host setup: swapped-out guest memory stays
        # on disk after the guest is gone.
        assertion = config.swapDevices == [ ] && !config.zramSwap.enable;
        message = "services.hearth.host: a Hearth host has no swap (swapDevices and zramSwap); guest memory must never be written to disk.";
      }
      {
        assertion = cfg.arcMaxMiB == null || cfg.arcMaxMiB >= 128;
        message = "services.hearth.host: arcMaxMiB must be at least 128.";
      }
    ];
    # A warning, not a refusal, so a host configured before the option still
    # builds; set it before the host runs guests near its memory.
    warnings = lib.optional (cfg.arcMaxMiB == null)
      "services.hearth.host: arcMaxMiB is unset, so the ZFS ARC may grow into the memory guests need.";
    boot.kernelParams = lib.optional (cfg.arcMaxMiB != null) "zfs.zfs_arc_max=${toString (cfg.arcMaxMiB * 1024 * 1024)}";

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
    environment.etc."hearth/host.env".text = envFile.text;
    # hearth-host turns egress on for every machine when this file exists.
    environment.etc."hearth/egress.toml" = mkIf cfg.egress.enable {
      text = egressConfig;
      mode = "0600";
    };

    # Root-owned and not writable by anyone else, as the jailer requires.
    systemd.tmpfiles.rules = [
      "d ${cfg.stateDir} 0700 root root -"
      "d ${cfg.jail.base} 0755 root root -"
    ];
    # The cgroup-v2 parent for jailed VMMs, with memory and pids accounting.
    # hearth-jail-anchor (below) keeps both enabled for the VMMs' cgroups.
    systemd.slices.hearth = {
      description = "Hearth machines";
      sliceConfig = {
        MemoryAccounting = true;
        TasksAccounting = true;
      };
    };
    # systemd runs the filesystem helper's units as this UID/GID and refuses
    # one with no account. A NixOS system user is locked and has no login shell.
    users.users.hearth-fs = {
      isSystemUser = true;
      uid = cfg.filesystem.uid;
      group = "hearth-fs";
      description = "Hearth filesystem helper";
    };
    users.groups.hearth-fs.gid = cfg.filesystem.gid;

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
    # Hearth's own table accepts a guest's proxy and DNS traffic, but an accept in
    # one nftables chain does not stop a later chain, and the firewall's input
    # chain runs later with a default of drop. So the firewall has to allow the
    # same ports on the machines' TAPs. Hearth's table still decides which
    # traffic gets this far: only a TAP's own guest, to its own host address.
    networking.firewall = mkIf cfg.egress.enable (
      if config.networking.nftables.enable then
        {
          extraInputRules = ''
            iifname "hth*" tcp dport { 53, 3128 } accept comment "Hearth guest egress"
            iifname "hth*" udp dport 53 accept comment "Hearth guest egress"
          '';
        }
      else
        {
          interfaces."hth+" = {
            allowedTCPPorts = [ 53 3128 ];
            allowedUDPPorts = [ 53 ];
          };
        }
    );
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
      // lib.optionalAttrs cfg.egress.enable {
        # Root, because it binds port 53 on each machine's address and keeps
        # the request log root-owned; every other capability is taken away.
        hearth-egress = {
          description = "Hearth guest egress: per-machine proxy and resolver";
          wantedBy = [ "multi-user.target" ];
          after = [ "network.target" ];
          unitConfig.ConditionPathExists = "/etc/hearth/egress.toml";
          path = [ pkgs.iproute2 ];
          serviceConfig = {
            ExecStart = "${cfg.package}/bin/hearth-egress /etc/hearth/egress.toml";
            Restart = "always";
            RestartSec = 1;
            StateDirectory = "hearth-egress";
            StateDirectoryMode = "0700";
            # /run/hearth holds the events socket hearth-host writes to; it
            # stays across restarts so a stale socket is replaced, not lost.
            RuntimeDirectory = "hearth";
            RuntimeDirectoryPreserve = true;
            CapabilityBoundingSet = [ "CAP_NET_BIND_SERVICE" ];
            NoNewPrivileges = true;
            ProtectSystem = "strict";
            ProtectHome = true;
            PrivateTmp = true;
            RestrictAddressFamilies = [
              "AF_INET"
              "AF_INET6"
              "AF_UNIX"
              "AF_NETLINK"
            ];
            UMask = "0077";
          };
        };
      }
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
      }
      // {
        # systemd enables memory and pids in hearth.slice for its children
        # only while one of its own units needs them, and Hearth does not
        # enable controllers. This unit keeps them enabled for jailed VMMs.
        hearth-jail-anchor = {
          description = "Keep memory and pids enabled in hearth.slice for jailed VMMs";
          wantedBy = [ "multi-user.target" ];
          serviceConfig = {
            Slice = "hearth.slice";
            ExecStart = "${pkgs.coreutils}/bin/sleep infinity";
            MemoryAccounting = true;
            TasksAccounting = true;
            Restart = "always";
            DynamicUser = true;
            NoNewPrivileges = true;
            PrivateNetwork = true;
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
