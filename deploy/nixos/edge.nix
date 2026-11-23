# The edge proxy for published apps (docs/plans/permanent-hosting.md). Off unless
# enabled. Hearth's `[hosting] domain` and a DNS record are the operator's.
{
  config,
  lib,
  ...
}:
let
  cfg = config.services.hearth.edge;
in
{
  options.services.hearth.edge = {
    enable = lib.mkEnableOption "the edge proxy for published apps";
    controlAddress = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1:8080";
      description = "Where the control plane listens.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.caddy = {
      enable = true;
      # A certificate only for a name the control plane says is a live route.
      globalConfig = ''
        on_demand_tls {
          ask http://${cfg.controlAddress}/api/internal/tls/ask
        }
      '';
      extraConfig = ''
        https:// {
          tls {
            on_demand
          }
          reverse_proxy ${cfg.controlAddress}
        }
      '';
    };
    networking.firewall.allowedTCPPorts = [
      80
      443
    ];
  };
}
