{
  description = "Hearth on NixOS: host and control-plane modules, and their private network";

  # The same nixpkgs as the guest image (images/nixos).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
  # The recovery scripts the modules install (only scripts/, not the repo).
  inputs.hearth-scripts = {
    url = "path:../../scripts";
    flake = false;
  };

  outputs =
    {
      self,
      nixpkgs,
      hearth-scripts,
    }:
    let
      systems = [
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      # Configurations used only to evaluate the modules (`nix eval
      # .#evalChecks.<system>`): the Hearth package is a stand-in, never built.
      example =
        system: module:
        nixpkgs.lib.nixosSystem {
          inherit system;
          modules = [
            self.nixosModules.default
            module
            (
              { pkgs, ... }:
              {
                boot.loader.grub.enable = false;
                fileSystems."/" = {
                  device = "/dev/disk/by-label/nixos";
                  fsType = "ext4";
                };
                system.stateVersion = "26.05";
                _module.args.hearth = pkgs.writeShellScriptBin "hearth-stand-in" "exit 1";
              }
            )
          ];
        };
      hostExample = system: example system hostModule;
      hostModule =
        { hearth, ... }:
        {
          networking.hostName = "h1";
          networking.hostId = "8425e349";
          services.hearth.host = {
            enable = true;
            package = hearth;
            # Evaluation fixture only; not a built/qualified appliance.
            filesystem.appliance = hearth;
            controlPlaneKeys = [ "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIControlPlaneKeyForEvaluation0000 hearth-control" ];
            controlPlaneAddresses = [ "10.77.0.1" ];
            arcMaxMiB = 8192;
            egress = {
              enable = true;
              allow = [
                "crates.io"
                "*.github.com"
              ];
            };
            replication = {
              enable = true;
              target = "backup/hearth";
              ssh = "replica@vault.example.org";
              keepTarget = 0;
            };
          };
          services.hearth.network = {
            enable = true;
            address = "10.77.0.2/24";
            privateKeyFile = "/var/lib/hearth/wireguard.key";
            peers = [
              {
                name = "control";
                publicKey = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
                endpoint = "control.example.org:51820";
                allowedIPs = [ "10.77.0.1/32" ];
              }
            ];
          };
        };
      controlExample =
        system:
        example system (
          { hearth, ... }:
          {
            networking.hostName = "control";
            services.hearth.control = {
              enable = true;
              package = hearth;
              settings = {
                public_url = "https://hearth.example.org";
                listen = "127.0.0.1:8080";
              };
              backups.pitr.passphraseFile = "/etc/hearth/wal.pass";
              backups.offsite = {
                enable = true;
                dest = "/srv/hearth";
                ssh = "offsite@vault.example.org";
              };
              render.enable = true;
            };
            services.hearth.network = {
              enable = true;
              mode = "tailscale";
            };
          }
        );
    in
    {
      nixosModules =
        let
          scriptsSrc = hearth-scripts;
        in
        rec {
          host = import ./host.nix { inherit scriptsSrc; };
          control = import ./control.nix { inherit scriptsSrc; };
          network = ./network.nix;
          edge = ./edge.nix;
          default = {
            imports = [
              host
              control
            ];
          };
        };

      nixosConfigurations = {
        example-host = hostExample "aarch64-linux";
        example-control = controlExample "aarch64-linux";
      };

      evalChecks = forAllSystems (
        system:
        import ./checks.nix {
          lib = nixpkgs.lib;
          host = (hostExample system).config;
          control = (controlExample system).config;
          # The host above with a Firecracker that takes a drive's `discard`.
          discarding =
            (example system (
              { pkgs, ... }:
              {
                imports = [ hostModule ];
                services.hearth.host.firecracker = pkgs.writeShellScriptBin "firecracker-1.17.0" "exit 1";
              }
            )).config;
          nftablesHost =
            (example system (
              { ... }:
              {
                imports = [ hostModule ];
                networking.nftables.enable = true;
              }
            )).config;
          edge =
            (example system (
              { ... }:
              {
                imports = [ hostModule ./edge.nix ];
                services.hearth.edge.enable = true;
              }
            )).config;
          classed =
            (example system (
              { ... }:
              {
                imports = [ hostModule ];
                services.hearth.host.egress = {
                  enable = true;
                  allow = [ "crates.io" ];
                  classes = [
                    {
                      name = "ci";
                      images = [ "ci-*" ];
                      allow = [ "github.com" "*.blob.core.windows.net" ];
                    }
                  ];
                };
              }
            )).config;
          # Missing hostId and control plane key: must be refused.
          broken =
            (example system (
              { hearth, ... }:
              {
                services.hearth.host = {
                  enable = true;
                  package = hearth;
                };
                swapDevices = [ { device = "/swapfile"; } ];
              }
            )).config;
        }
      );
    };
}
