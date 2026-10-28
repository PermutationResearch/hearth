# The Hearth control plane on NixOS: PostgreSQL with the runtime role and a
# serving login that owns nothing (docs/operations/database-roles.md), WAL
# archiving and base backups (docs/operations/recovery.md), the hardened
# service, and off-host copies.
# `scriptsSrc` is the repository's scripts/ directory (the flake passes it).
{ scriptsSrc }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.hearth.control;
  pg = config.services.postgresql;
  inherit (lib) mkEnableOption mkIf mkOption types;
  toml = pkgs.formats.toml { };
  scripts = pkgs.callPackage ./scripts.nix {
    src = scriptsSrc;
    postgresql = pg.package;
  };
  socket = "/run/postgresql";
  db = cfg.database.name;
  settings = {
    state_dir = cfg.stateDir;
    database_url = "host=${socket} dbname=${db} user=hearth_serve";
    owner_database_url = "host=${socket} dbname=${db} user=hearth";
  }
  # The control plane offers html_render only when it has a renderer.
  // lib.optionalAttrs cfg.render.enable {
    render.socket = "/run/hearth-render/render.sock";
  }
  // cfg.settings;
  configFile = toml.generate "control.toml" settings;
  pitr = cfg.backups.pitr;
  offsite = cfg.backups.offsite;
in
{
  imports = [ ./network.nix ];

  options.services.hearth.control = {
    enable = mkEnableOption "the Hearth control plane";
    package = mkOption {
      type = types.package;
      description = "The Hearth binaries; `bin/hearth-control` is used.";
    };
    stateDir = mkOption {
      type = types.str;
      default = "/var/lib/hearth-control";
      description = "CA, control and agent keys, known hosts. Back it up; every instance of one installation needs the same CA.";
    };
    settings = mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''
        {
          public_url = "https://hearth.example.org";
          listen = "127.0.0.1:8080";
          oidc = { issuer = "https://idp.example.org"; client_id = "hearth"; client_secret_file = "/run/secrets/oidc"; };
          instance_admins = [ { subject = "..."; } ];
          placement = { strategy = "spread"; };
        }
      '';
      description = "Everything else in control.toml (see the control plane's Config). state_dir and the database URLs are set here.";
    };
    database = {
      createLocally = mkOption {
        type = types.bool;
        default = true;
        description = "Run PostgreSQL here, with the owner login `hearth` and the serving login `hearth_serve`.";
      };
      name = mkOption {
        type = types.str;
        default = "hearth";
      };
    };
    backups = {
      pitr = {
        enable = mkOption {
          type = types.bool;
          default = true;
          description = "Archive WAL and take daily base backups, for point-in-time recovery.";
        };
        archiveDir = mkOption {
          type = types.str;
          default = "/var/lib/hearth-wal";
        };
        baseDir = mkOption {
          type = types.str;
          default = "/var/lib/hearth-pg-base";
        };
        keep = mkOption {
          type = types.ints.positive;
          default = 7;
        };
        passphraseFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "/etc/hearth/wal.pass";
          description = "Encrypts the archive and base backups; readable by postgres only, never in the Nix store.";
        };
      };
      offsite = {
        enable = mkEnableOption "append-only off-host copies of base backups and WAL (hearth-offsite.sh)";
        dest = mkOption {
          type = types.str;
          example = "/srv/hearth";
        };
        ssh = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "offsite@vault.example.org";
        };
        interval = mkOption {
          type = types.str;
          default = "*:0/5";
        };
      };
    };
    render = {
      enable = mkEnableOption "the html_render renderer: hearth-render.socket, which draws each page in headless Chromium with no network (docs/plans/html-render-static-snapshots.md)";
      chromium = mkOption {
        type = types.package;
        default = pkgs.chromium;
        defaultText = lib.literalExpression "pkgs.chromium";
        description = "The Chromium whose `bin/chromium` draws pages.";
      };
      maxConnections = mkOption {
        type = types.ints.positive;
        default = 4;
        description = "Pages drawn at once; each may use 1 GiB.";
      };
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = !(pitr.enable && cfg.database.createLocally) || pitr.passphraseFile != null;
        message = "services.hearth.control.backups.pitr: give passphraseFile; the WAL archive is encrypted.";
      }
      {
        assertion = pitr.passphraseFile == null || !(lib.hasPrefix builtins.storeDir pitr.passphraseFile);
        message = "services.hearth.control.backups.pitr: the passphrase must not be in the Nix store.";
      }
      {
        assertion = !(settings ? database_role);
        message = "services.hearth.control: the serving login hearth_serve already holds only hearth_app's rights; do not set database_role.";
      }
    ];

    users.users.hearth = {
      isSystemUser = true;
      group = "hearth";
      home = cfg.stateDir;
    };
    users.groups.hearth = { };

    services.postgresql = mkIf cfg.database.createLocally {
      enable = true;
      ensureDatabases = [ db ];
      ensureUsers = [
        {
          name = "hearth";
          ensureDBOwnership = true;
        }
        { name = "hearth_serve"; }
      ];
      # The service's OS user may connect as the owner (to migrate) and as the
      # serving login; nobody else may connect as either.
      identMap = ''
        hearth hearth hearth
        hearth hearth hearth_serve
      '';
      authentication = lib.mkBefore ''
        local ${db} hearth,hearth_serve peer map=hearth
      '';
      settings = mkIf pitr.enable {
        wal_level = "replica";
        archive_mode = "on";
        archive_timeout = 60;
        archive_command = "${scripts}/bin/hearth-wal-archive.sh push --archive ${pitr.archiveDir} --passphrase-file ${toString pitr.passphraseFile} %p %f";
      };
    };

    # hearth_app: what serving may do (granted by every migrate). The serving
    # login holds only it.
    systemd.services.hearth-db-roles = mkIf cfg.database.createLocally {
      description = "Hearth database roles";
      after = [ "postgresql.service" ];
      requires = [ "postgresql.service" ];
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        Type = "oneshot";
        User = "postgres";
        RemainAfterExit = true;
      };
      script = ''
        ${pg.package}/bin/psql -X -v ON_ERROR_STOP=1 -d ${db} <<'SQL'
        DO $$ BEGIN
          IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'hearth_app') THEN
            CREATE ROLE hearth_app NOLOGIN;
          END IF;
        END $$;
        GRANT hearth_app TO hearth_serve;
        SQL
      '';
    };

    systemd.services.hearth-control = {
      description = "Hearth control plane";
      after = [
        "network-online.target"
        "postgresql.service"
        "hearth-db-roles.service"
      ];
      wants = [ "network-online.target" ];
      requires = lib.optional cfg.database.createLocally "hearth-db-roles.service";
      wantedBy = [ "multi-user.target" ];
      path = [ pkgs.openssh ];
      serviceConfig = {
        Type = "simple";
        User = "hearth";
        Group = "hearth";
        ExecStartPre = "${cfg.package}/bin/hearth-control --config ${configFile} migrate";
        ExecStart = "${cfg.package}/bin/hearth-control --config ${configFile} serve";
        Restart = "on-failure";
        RestartSec = "5s";
        StateDirectory = lib.removePrefix "/var/lib/" cfg.stateDir;
        StateDirectoryMode = "0700";
        UMask = "0077";
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        RestrictSUIDSGID = true;
        RestrictRealtime = true;
        RestrictNamespaces = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        # Drain, then hand running threads to other instances.
        TimeoutStopSec = "30s";
      };
    };

    # The same units as deploy/systemd/hearth-render.socket and
    # hearth-render@.service. The page's scripts run in the service, so it
    # has no network: each of PrivateNetwork, RestrictAddressFamilies and
    # IPAddressDeny blocks it by itself.
    systemd.sockets.hearth-render = mkIf cfg.render.enable {
      description = "Hearth page renderer";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = "/run/hearth-render/render.sock";
        SocketUser = "root";
        SocketGroup = "hearth";
        SocketMode = "0660";
        DirectoryMode = "0755";
        Accept = true;
        MaxConnections = cfg.render.maxConnections;
      };
    };

    systemd.services."hearth-render@" = mkIf cfg.render.enable {
      description = "Hearth page renderer (one page)";
      environment.HEARTH_RENDER_CHROMIUM = "${cfg.render.chromium}/bin/chromium";
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/hearth-render-page";
        StandardInput = "socket";
        StandardOutput = "socket";
        StandardError = "journal";
        DynamicUser = true;
        PrivateNetwork = true;
        RestrictAddressFamilies = "AF_UNIX";
        IPAddressDeny = "any";
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        NoNewPrivileges = true;
        RestrictSUIDSGID = true;
        RestrictRealtime = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        MemoryMax = "1G";
        TasksMax = 256;
        RuntimeMaxSec = 60;
      };
    };

    systemd.tmpfiles.rules = lib.optionals pitr.enable [
      "d ${pitr.archiveDir} 0700 postgres postgres -"
      "d ${pitr.baseDir} 0700 postgres postgres -"
    ];

    systemd.services.hearth-pg-basebackup = mkIf (pitr.enable && cfg.database.createLocally) {
      description = "Hearth PostgreSQL base backup";
      after = [ "postgresql.service" ];
      serviceConfig = {
        Type = "oneshot";
        User = "postgres";
        ExecStart = lib.concatStringsSep " " [
          "${scripts}/bin/hearth-pg-basebackup.sh"
          "--dbname 'host=${socket} dbname=postgres'"
          "--out ${pitr.baseDir}"
          "--passphrase-file ${toString pitr.passphraseFile}"
          "--keep ${toString pitr.keep}"
          "--archive ${pitr.archiveDir}"
          "--bindir ${pg.package}/bin"
        ];
        NoNewPrivileges = true;
        PrivateTmp = true;
        UMask = "0077";
        Nice = 10;
        IOSchedulingClass = "idle";
      };
    };
    systemd.timers.hearth-pg-basebackup = mkIf (pitr.enable && cfg.database.createLocally) {
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = "daily";
        RandomizedDelaySec = 900;
        Persistent = true;
      };
    };

    systemd.services.hearth-offsite = mkIf offsite.enable {
      description = "Hearth off-host copy of base backups and WAL";
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      serviceConfig = {
        Type = "oneshot";
        User = "postgres";
        ExecStart = lib.concatStringsSep " " (
          [
            "${scripts}/bin/hearth-offsite.sh"
            "--dest ${offsite.dest}"
            "--pg-base ${pitr.baseDir}"
            "--wal ${pitr.archiveDir}"
          ]
          ++ lib.optional (offsite.ssh != null) "--ssh ${offsite.ssh}"
        );
        NoNewPrivileges = true;
        PrivateTmp = true;
        UMask = "0077";
      };
    };
    systemd.timers.hearth-offsite = mkIf offsite.enable {
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = offsite.interval;
        Persistent = true;
      };
    };

    environment.systemPackages = [
      cfg.package
      scripts
    ];
  };
}
