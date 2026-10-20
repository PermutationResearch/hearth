# The private network between Hearth's control plane and its hosts: a
# WireGuard mesh, or Tailscale. Host RPC (SSH) and anything else Hearth's own
# nodes talk to each other on is opened on the private interface only, never
# on the public one.
{ config, lib, ... }:
let
  cfg = config.services.hearth.network;
  inherit (lib) mkEnableOption mkIf mkMerge mkOption types;
  peer = types.submodule {
    options = {
      name = mkOption {
        type = types.strMatching "[a-z0-9][a-z0-9-]{0,30}";
        description = "A name for the peer (used in unit names).";
      };
      publicKey = mkOption {
        type = types.str;
        description = "The peer's WireGuard public key.";
      };
      endpoint = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "203.0.113.7:51820";
        description = "Where to reach the peer; null when it always connects first.";
      };
      allowedIPs = mkOption {
        type = types.listOf types.str;
        example = [ "10.77.0.2/32" ];
        description = "The peer's private addresses.";
      };
      persistentKeepalive = mkOption {
        type = types.nullOr types.ints.unsigned;
        default = 25;
        description = "Keep NAT mappings open; null to disable.";
      };
    };
  };
in
{
  options.services.hearth.network = {
    enable = mkEnableOption "the private network between Hearth's control plane and its hosts";
    mode = mkOption {
      type = types.enum [
        "wireguard"
        "tailscale"
      ];
      default = "wireguard";
      description = "A WireGuard mesh configured here, or Tailscale.";
    };
    interface = mkOption {
      type = types.str;
      default = if cfg.mode == "wireguard" then "hearth0" else "tailscale0";
      defaultText = lib.literalExpression ''if mode == "wireguard" then "hearth0" else "tailscale0"'';
      description = "The private interface.";
    };
    address = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "10.77.0.1/24";
      description = "This node's WireGuard address, with its prefix.";
    };
    listenPort = mkOption {
      type = types.port;
      default = 51820;
    };
    privateKeyFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/lib/hearth/wireguard.key";
      description = "This node's WireGuard private key (wg genkey), readable by root only. Never in the Nix store.";
    };
    peers = mkOption {
      type = types.listOf peer;
      default = [ ];
    };
    allowedTCPPorts = mkOption {
      type = types.listOf types.port;
      default = [ ];
      description = "Ports open on the private interface only. The host and control modules add theirs.";
    };
  };

  config = mkIf cfg.enable (mkMerge [
    {
      networking.firewall.enable = lib.mkDefault true;
      networking.firewall.interfaces.${cfg.interface}.allowedTCPPorts = cfg.allowedTCPPorts;
    }
    (mkIf (cfg.mode == "wireguard") {
      assertions = [
        {
          assertion = cfg.address != null && cfg.privateKeyFile != null;
          message = "services.hearth.network: WireGuard needs address and privateKeyFile.";
        }
        {
          assertion = cfg.peers != [ ];
          message = "services.hearth.network: WireGuard needs at least one peer.";
        }
        {
          assertion = cfg.privateKeyFile == null || !(lib.hasPrefix builtins.storeDir cfg.privateKeyFile);
          message = "services.hearth.network: the WireGuard private key must not be in the Nix store (it is world-readable).";
        }
      ];
      networking.wireguard.interfaces.${cfg.interface} = {
        ips = [ cfg.address ];
        inherit (cfg) listenPort privateKeyFile;
        peers = map (p: {
          inherit (p)
            name
            publicKey
            endpoint
            allowedIPs
            persistentKeepalive
            ;
        }) cfg.peers;
      };
      networking.firewall.allowedUDPPorts = [ cfg.listenPort ];
    })
    (mkIf (cfg.mode == "tailscale") {
      services.tailscale.enable = true;
    })
  ]);
}
