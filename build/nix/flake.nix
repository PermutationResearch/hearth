{
  description = "Hearth image-build operator tools, separate from the guest image lock";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/26f4107e47e3ad0ffd0db220469ba83b6f6d96e8";
    nix-grpc-store = {
      url = "github:Mic92/nix-grpc-store/199d78a4a8d45b480acde25f4a191e6034f94c5d";
      flake = false;
    };
  };

  outputs = { nixpkgs, nix-grpc-store, ... }:
    let
      systems = [ "aarch64-linux" "x86_64-linux" ];
      forSystems = nixpkgs.lib.genAttrs systems;
      tools = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          nix = pkgs.nix;
          # Both sides use this exact libnix ABI, not upstream's Nix master.
          callPackage = pkgs.newScope {
            stdenv = pkgs.clangStdenv;
            jwt-cpp = pkgs.callPackage "${nix-grpc-store}/nix/packages/jwt-cpp.nix" { };
          };
          client = (callPackage "${nix-grpc-store}/nix/packages/wrap-nix.nix" { inherit callPackage; }) nix;
          daemon = callPackage "${nix-grpc-store}/nix/packages/nix-grpc-store.nix" {
            inherit (nix.libs) nix-store nix-util;
          };
        in { inherit client daemon; default = client; };
    in {
      packages = forSystems tools;
      checks = forSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          synthetic = pkgs.runCommand "hearth-grpc-spike" { } ''
            printf '%s\n' 'hearth signed remote-build spike' > "$out"
          '';
        });
      devShells = forSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          spike = pkgs.mkShellNoCC {
            packages = [ pkgs.hello pkgs.jq ];
            shellHook = ''export HEARTH_GRPC_SPIKE=complete-environment'';
          };
        });
    };
}
