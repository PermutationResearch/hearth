{
  description = "Hearth NixOS guest: a bare ext4 root filesystem and a pinned kernel for Firecracker";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      # Firecracker's own CI guest kernel (6.1, virtio drivers built in, no
      # modules), pinned by hash. The guest boots it directly, without an initrd.
      ciKernel = {
        aarch64-linux = {
          url = "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261014-be8fe2826184-0/aarch64/vmlinux-6.1.188";
          hash = "sha256-JfL8cGNT7GT+P4IuGEbJLh2bu5iG2E567u0dIfGhHNk=";
        };
        x86_64-linux = {
          url = "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261014-be8fe2826184-0/x86_64/vmlinux-6.1.188";
          hash = "sha256-AAFDnkbblcd07kwBpRFJWJojfKwL+SCiZgctEOYw4Ew=";
        };
      };

      guestSystem =
        system:
        nixpkgs.lib.nixosSystem {
          inherit system;
          modules = [ self.nixosModules.guest ];
        };

      # The CI image: the guest, plus GitHub's runner and the job gate. The gate's
      # source is outside this flake's directory, in the same repository.
      ciSystem =
        system:
        nixpkgs.lib.nixosSystem {
          inherit system;
          modules = [
            self.nixosModules.guest
            self.nixosModules.ciRunner
            { hearth.ciRunner.gateSource = self.sourceInfo.outPath + "/crates/hearth-ci-gate"; }
          ];
        };

      scriptedRunner =
        system: runner:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          machine = {
            aarch64-linux = "ARM aarch64";
            x86_64-linux = "x86-64";
          }.${system};
        in
        pkgs.runCommand "hearth-script-runner" { nativeBuildInputs = [ pkgs.file ]; } ''
          export LC_ALL=C
          description=$(file -b ${runner})
          case "$description" in
            "ELF 64-bit LSB executable, ${machine},"*|"ELF 64-bit LSB pie executable, ${machine},"*) ;;
            *) echo "runner is not a 64-bit ${machine} ELF executable" >&2; exit 1 ;;
          esac
          case "$description" in
            *"interpreter "*) echo "runner must not require an ELF interpreter" >&2; exit 1 ;;
          esac
          case "$description" in
            *"statically linked"*|*"static-pie linked"*) ;;
            *) echo "runner must be statically linked" >&2; exit 1 ;;
          esac
          install -Dm555 ${runner} $out/bin/hearth-script
        '';

      scriptedGuest =
        system: runner:
        nixpkgs.lib.nixosSystem {
          inherit system;
          modules = [
            self.nixosModules.guest
            ({ ... }: {
              services.hearth.scriptRunner.package = scriptedRunner system runner;
            })
          ];
        };

      rootfsOf =
        pkgs: toplevel:
        pkgs.callPackage "${nixpkgs}/nixos/lib/make-ext4-fs.nix" {
          storePaths = [ toplevel ];
          volumeLabel = "nixos";
          populateImageCommands = ''
            mkdir -p ./files/sbin ./files/etc ./files/nix/var/nix/profiles
            # The kernel runs /sbin/init when no init= is given.
            ln -s ${toplevel}/init ./files/sbin/init
            ln -s ${toplevel} ./files/nix/var/nix/profiles/system-1-link
            ln -s system-1-link ./files/nix/var/nix/profiles/system
            touch ./files/etc/NIXOS
          '';
        };
    in
    {
      nixosModules.guest = ./guest.nix;
      nixosModules.ciRunner = ./ci-runner.nix;

      lib.scriptedRunner = { system, runner }: scriptedRunner system runner;

      # The caller supplies a runner built for `system`; this does not enable
      # script execution in the control plane.
      lib.scriptedRootfs =
        { system, runner }:
        rootfsOf nixpkgs.legacyPackages.${system} (scriptedGuest system runner).config.system.build.toplevel;

      # What the guest module must produce, checked by evaluation alone:
      # `nix eval .#evalChecks.aarch64-linux --json` prints {"checked":…,"failures":[],"ok":true}.
      evalChecks = forAllSystems (
        system:
        let
          config = (guestSystem system).config;
          ci = (ciSystem system).config;
          ciRegister = ci.systemd.services."hearth-ci-register@".serviceConfig;
          ciRunner = ci.systemd.services.hearth-ci-runner;
          pkgs = nixpkgs.legacyPackages.${system};
          fixtureRunner = pkgs.writeText "fixture-runner" "fixture";
          scripted = (scriptedGuest system fixtureRunner).config;
          timer = config.systemd.timers.fstrim.timerConfig;
          net = config.systemd.services.hearth-net;
          has = nixpkgs.lib.hasInfix;
          before = first: second: text:
            let
              split = nixpkgs.lib.splitString second text;
            in
            builtins.length split > 1 && has first (builtins.head split);
          checks = {
            "guest: egress setup runs only when the kernel command line asks" =
              has "*\" hearth.egress=1 \"*" net.script
              && before "*) exit 0 ;;" "ip route replace default" net.script
              && before "*) exit 0 ;;" "/run/hearth/egress.env" net.script;
            "guest: the resolver is registered with resolvconf, after its boot update" =
              has "resolvconf -a eth0" net.script
              && builtins.elem "resolvconf.service" net.after
              && builtins.elem config.networking.resolvconf.package net.path;
            "guest: no proxy is baked into the image" =
              !(config.environment.sessionVariables ? http_proxy)
              && !(config.environment.sessionVariables ? https_proxy);
            "guest: login shells take the proxy only from a checked file" =
              has "/run/hearth/egress.env" config.environment.extraInit
              && has "http://172.30.*:3128)" config.environment.extraInit;
            "guest: timesyncd is off, because NTP has no route out" =
              !config.services.timesyncd.enable && config.networking.timeServers == [ ];
            "guest: the plain image has no runner in it" =
              !(config.systemd.services ? hearth-ci-runner)
              && !(config.systemd.sockets ? hearth-ci-register);
            "ci: the registration arrives on vsock, one connection per instance" =
              ci.systemd.sockets.hearth-ci-register.socketConfig.ListenStream == "vsock::7701"
              && ci.systemd.sockets.hearth-ci-register.socketConfig.Accept
              && ciRegister.StandardInput == "socket";
            "ci: the runner is not root and cannot gain privileges" =
              ciRunner.serviceConfig.User == "runner" && ciRunner.serviceConfig.NoNewPrivileges;
            "ci: the registration file goes as soon as the runner is up" =
              has "rm -f /run/hearth-ci/runner.env" ciRunner.serviceConfig.ExecStartPost;
            "ci: the machine powers off when the runner ends, and it never restarts" =
              has "poweroff" ciRunner.serviceConfig.ExecStopPost
              && ciRunner.serviceConfig.Restart == "no";
            "ci: nothing starts the runner but the registration" =
              ciRunner.wantedBy == [ ];
            "guest: the root disk is trimmed daily, catching up after a stop" =
              config.services.fstrim.enable
              && config.services.fstrim.interval == "daily"
              && (timer.Persistent or false);
            "guest: the script runner is absent by default" =
              config.services.hearth.scriptRunner.package == null;
            "guest: an opted-in runner uses the fixed path" =
              builtins.elem
                "L+ /usr/local/libexec/hearth-script - - - - ${scripted.services.hearth.scriptRunner.package}/bin/hearth-script"
                scripted.systemd.tmpfiles.rules;
            "guest: the scripted image has a distinct system closure" =
              (self.lib.scriptedRootfs { inherit system; runner = fixtureRunner; }).drvPath
              != (rootfsOf pkgs config.system.build.toplevel).drvPath;
          };
          failures = builtins.attrNames (nixpkgs.lib.filterAttrs (_: ok: !ok) checks);
        in
        {
          ok = failures == [ ];
          inherit failures;
          checked = builtins.length (builtins.attrNames checks);
        }
      );

      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          toplevel = (guestSystem system).config.system.build.toplevel;
        in
        rec {
          # No partition table: hearth-host writes this straight onto a zvol
          # and grows it with resize2fs.
          rootfs = rootfsOf pkgs toplevel;
          ci-rootfs = rootfsOf pkgs (ciSystem system).config.system.build.toplevel;
          kernel = pkgs.fetchurl ciKernel.${system};
          default = rootfs;
        }
      );
    };
}
