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

      rootfsFor =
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

      lib.scriptedRunner = { system, runner }: scriptedRunner system runner;

      # The caller supplies a runner built for `system`; this does not enable
      # script execution in the control plane.
      lib.scriptedRootfs =
        { system, runner }:
        rootfsFor nixpkgs.legacyPackages.${system} (scriptedGuest system runner).config.system.build.toplevel;

      # What the guest module must produce, checked by evaluation alone:
      # `nix eval .#evalChecks.aarch64-linux --json` prints {"checked":…,"failures":[],"ok":true}.
      evalChecks = forAllSystems (
        system:
        let
          config = (guestSystem system).config;
          pkgs = nixpkgs.legacyPackages.${system};
          fixtureRunner = pkgs.writeText "fixture-runner" "fixture";
          scripted = (scriptedGuest system fixtureRunner).config;
          timer = config.systemd.timers.fstrim.timerConfig;
          checks = {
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
              != (rootfsFor pkgs config.system.build.toplevel).drvPath;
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
          rootfs = rootfsFor pkgs toplevel;
          kernel = pkgs.fetchurl ciKernel.${system};
          default = rootfs;
        }
      );
    };
}
