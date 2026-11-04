# A Hearth CI machine: GitHub's runner, one job, then power off. Imported on top
# of guest.nix (docs/plans/github-actions-runner.md, piece 2).
#
# The registration arrives once, over vsock, from the control plane through the
# host's relay. It is never in the image, the boot arguments or a log: the
# register service keeps it in /run, the runner's unit reads it at start, and the
# file is removed as soon as the runner is up.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.hearth.ciRunner;
  gate = pkgs.rustPlatform.buildRustPackage {
    pname = "hearth-ci-gate";
    version = "0.1.0";
    src = cfg.gateSource;
    cargoLock.lockFile = cfg.gateSource + "/Cargo.lock";
  };
  hook = pkgs.writeShellScript "job-started.sh" ''
    exec ${gate}/bin/hearth-ci-gate
  '';
  register = pkgs.writeShellScript "hearth-ci-register" ''
    set -eu
    PATH=${lib.makeBinPath [ pkgs.coreutils pkgs.systemd ]}
    umask 077
    refuse() { printf 'refused: %s\n' "$1"; exit 1; }
    # One registration for the life of the machine. The directory is made by
    # systemd's RuntimeDirectory for this unit, owned by root.
    [ ! -e /run/hearth-ci/registered ] || refuse "already registered"
    IFS= read -r repository || refuse "no repository"
    IFS= read -r jit || refuse "no registration"
    case "$repository" in
      "" | *[!0-9]*) refuse "bad repository" ;;
    esac
    case "$jit" in
      "" | *[!A-Za-z0-9+/=_-]*) refuse "bad registration" ;;
    esac
    : > /run/hearth-ci/registered
    (umask 022; printf '%s\n' "$repository" > /run/hearth-ci/repository-id)
    printf 'ACTIONS_RUNNER_INPUT_JITCONFIG=%s\n' "$jit" > /run/hearth-ci/runner.env
    systemctl start --no-block hearth-ci-runner.service
    printf 'ok\n'
  '';
  start = pkgs.writeShellScript "hearth-ci-start" ''
    set -eu
    # The runner reads lowercase proxy variables when it starts. hearth-net wrote
    # this file, and only when the host proxies this machine.
    if [ -f /run/hearth/egress.env ] && [ ! -L /run/hearth/egress.env ]; then
      IFS= read -r proxy < /run/hearth/egress.env
      case "$proxy" in
        http://172.30.*:3128)
          export https_proxy="$proxy" http_proxy="$proxy"
          export no_proxy=localhost
          ;;
      esac
    fi
    export ACTIONS_RUNNER_HOOK_JOB_STARTED=${hook}
    exec ${pkgs.github-runner}/bin/Runner.Listener run --startuptype service
  '';
in
{
  options.hearth.ciRunner = {
    gateSource = lib.mkOption {
      type = lib.types.path;
      description = "The hearth-ci-gate crate's directory, with its own Cargo.lock.";
    };
    registerPort = lib.mkOption {
      type = lib.types.port;
      default = 7701;
      description = "The vsock port the registration arrives on. Must match the control plane.";
    };
  };

  config = {
    users.users.runner = {
      isSystemUser = true;
      group = "runner";
      home = "/var/lib/hearth-ci";
      createHome = true;
      shell = pkgs.bash;
    };
    users.groups.runner = { };

    # A common CI tool chain, and a loader so prebuilt binaries from actions run.
    programs.nix-ld.enable = true;
    environment.systemPackages = with pkgs; [
      gitMinimal
      curl
      gnutar
      gzip
      gnumake
      gcc
      nodejs
      python3
      socat
    ];

    systemd.sockets.hearth-ci-register = {
      description = "A CI machine's one registration, over vsock";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = "vsock::${toString cfg.registerPort}";
        Accept = true;
      };
    };
    systemd.services."hearth-ci-register@" = {
      description = "Receive this machine's runner registration";
      serviceConfig = {
        Type = "oneshot";
        ExecStart = register;
        StandardInput = "socket";
        StandardOutput = "socket";
        StandardError = "journal";
        RuntimeDirectory = "hearth-ci";
        RuntimeDirectoryMode = "0755";
        RuntimeDirectoryPreserve = "yes";
      };
    };

    systemd.services.hearth-ci-runner = {
      description = "GitHub's runner, for one job";
      after = [ "hearth-net.service" ];
      path = with pkgs; [ gitMinimal curl gnutar gzip gnumake gcc nodejs python3 socat coreutils bash ];
      environment = {
        RUNNER_ROOT = "/var/lib/hearth-ci";
        HOME = "/var/lib/hearth-ci";
      };
      serviceConfig = {
        User = "runner";
        Group = "runner";
        WorkingDirectory = "/var/lib/hearth-ci";
        EnvironmentFile = "/run/hearth-ci/runner.env";
        ExecStart = start;
        # `+` runs as root. The file is gone before any job can look for it. A job
        # runs as this same user, so it can read the runner's own environment, but by
        # then the registration is spent: it was for this one job.
        ExecStartPost = "+${pkgs.coreutils}/bin/rm -f /run/hearth-ci/runner.env";
        # One job, then nothing: the control plane sees a stopped machine.
        ExecStopPost = "+${pkgs.systemd}/bin/systemctl poweroff --no-block";
        Restart = "no";
        NoNewPrivileges = true;
      };
    };
  };
}
