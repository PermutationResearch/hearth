# What the modules must produce, checked by evaluation alone (nothing is
# built): `nix eval .#evalChecks.aarch64-linux --json` must print
# {"failures":[],"ok":true}.
{
  lib,
  host,
  control,
  broken,
  discarding,
  nftablesHost,
  edge,
  classed,
}:
let
  has = sub: s: lib.hasInfix sub s;
  failedAssertions = cfg: map (a: a.message) (lib.filter (a: !a.assertion) cfg.assertions);
  hearthWarnings = cfg: lib.filter (has "services.hearth.host") cfg.warnings;
  rootKey = builtins.head host.users.users.root.openssh.authorizedKeys.keys;
  hostEnv = host.environment.etc."hearth/host.env".text;
  wg = host.networking.wireguard.interfaces.hearth0;
  pgSettings = control.services.postgresql.settings;
  checks = {
    "host: no failed assertions" = failedAssertions host == [ ];
    "host: mandatory filesystem runtime supplied with pinned store paths" =
      host.services.hearth.host.filesystem.appliance != null
      && lib.all (name: has "${name}=/nix/store/" hostEnv) [
        "HEARTH_FILESYSTEM_SYSTEMD_RUN" "HEARTH_FILESYSTEM_SYSTEMCTL"
        "HEARTH_FILESYSTEM_PYTHON" "HEARTH_FILESYSTEM_HYPERVISOR"
        "HEARTH_FILESYSTEM_MKNOD" "HEARTH_FILESYSTEM_KILL"
        "HEARTH_FILESYSTEM_RUNTIME" "HEARTH_FILESYSTEM_RUNNER"
        "HEARTH_FILESYSTEM_WORKER" "HEARTH_FILESYSTEM_APPLIANCE"
      ]
      && has "/store-paths\n" hostEnv
      && host.services.hearth.host.filesystem.uid >= 65536;
    "broken host: missing appliance refuses configuration" =
      lib.any (has "filesystem.appliance") (failedAssertions broken);
    "host: ZFS and the jail slice" =
      lib.elem "zfs" (lib.attrNames (lib.filterAttrs (_: v: v) host.boot.supportedFilesystems))
      && host.systemd.slices ? hearth;
    "host: control plane key runs only hearth-host rpc, from its address" =
      lib.hasPrefix ''restrict,from="10.77.0.1",command="'' rootKey
      && has "/bin/hearth-host-env rpc\" ssh-ed25519 " rootKey;
    "host: hourly and daily snapshots kept 24 and 14" =
      has "--class hourly --keep 24" host.systemd.services.hearth-snapshot-hourly.serviceConfig.ExecStart
      && has "--class daily --keep 14" host.systemd.services.hearth-snapshot-daily.serviceConfig.ExecStart
      && host.systemd.timers.hearth-snapshot-hourly.timerConfig.OnCalendar == "hourly";
    "host: replication to the vault, deleting nothing there" =
      let
        exec = host.systemd.services.hearth-replicate.serviceConfig.ExecStart;
      in
      has "--keep-target 0" exec && has "--ssh replica@vault.example.org" exec;
    "host: SSH only on the private interface" =
      !host.services.openssh.openFirewall
      && lib.elem 22 host.networking.firewall.interfaces.hearth0.allowedTCPPorts
      && !(lib.elem 22 host.networking.firewall.allowedTCPPorts);
    "host: WireGuard mesh with the control plane" =
      wg.ips == [ "10.77.0.2/24" ]
      && (builtins.head wg.peers).endpoint == "control.example.org:51820"
      && lib.elem 51820 host.networking.firewall.allowedUDPPorts;
    "control: no failed assertions" = failedAssertions control == [ ];
    "control: WAL archived, encrypted, through the script" =
      pgSettings.archive_mode == "on"
      && has "hearth-wal-archive.sh push --archive /var/lib/hearth-wal --passphrase-file /etc/hearth/wal.pass %p %f" pgSettings.archive_command
      && pgSettings.archive_timeout == 60;
    "control: the service user may log in as owner and serving login only" =
      has "hearth hearth hearth_serve" control.services.postgresql.identMap
      && has "local hearth hearth,hearth_serve peer map=hearth" control.services.postgresql.authentication;
    "control: migrate before serve, hardened" =
      let
        sc = control.systemd.services.hearth-control.serviceConfig;
      in
      has "migrate" sc.ExecStartPre && has "serve" sc.ExecStart && sc.User == "hearth" && sc.NoNewPrivileges && sc.CapabilityBoundingSet == "";
    "control: daily base backups and five-minute off-host copies" =
      control.systemd.timers.hearth-pg-basebackup.timerConfig.OnCalendar == "daily"
      && control.systemd.timers.hearth-offsite.timerConfig.OnCalendar == "*:0/5"
      && has "--ssh offsite@vault.example.org" control.systemd.services.hearth-offsite.serviceConfig.ExecStart;
    "control: Tailscale as the private network" =
      control.services.tailscale.enable && control.networking.firewall.interfaces ? tailscale0;
    "control: the renderer has no network and only the control plane may call it" =
      let
        sc = control.systemd.services."hearth-render@".serviceConfig;
        so = control.systemd.sockets.hearth-render.socketConfig;
      in
      # `or`: a setting deleted fails this check rather than the evaluation.
      (sc.PrivateNetwork or false)
      && (sc.RestrictAddressFamilies or null) == "AF_UNIX"
      && (sc.IPAddressDeny or null) == "any"
      && (sc.DynamicUser or false) && sc.StandardInput == "socket"
      && has "/bin/hearth-render-page" sc.ExecStart
      && has "/bin/chromium" control.systemd.services."hearth-render@".environment.HEARTH_RENDER_CHROMIUM
      && so.Accept && so.SocketGroup == "hearth" && so.SocketMode == "0660";
    "host: no swap and a bounded ZFS ARC" =
      host.swapDevices == [ ] && !host.zramSwap.enable
      && lib.elem "zfs.zfs_arc_max=8589934592" host.boot.kernelParams;
    "broken host: refused for swap" = lib.any (has "has no swap") (failedAssertions broken);
    "broken host: an unbounded ARC warns but does not refuse" =
      lib.any (has "arcMaxMiB is unset") (hearthWarnings broken)
      && !(lib.any (has "arcMaxMiB") (failedAssertions broken));
    "host: a bounded ARC gives no warning" = hearthWarnings host == [ ];
    "host: guest discard only for a Firecracker that takes it" =
      lib.versionOlder (lib.getVersion host.services.hearth.host.firecracker) "1.17.0"
      && has "HEARTH_BLOCK_DISCARD=0\n" hostEnv
      && has "HEARTH_BLOCK_DISCARD=1\n" discarding.environment.etc."hearth/host.env".text
      && failedAssertions discarding == [ ];
    "host: egress writes its config root-only and runs its unit only with it" =
      let
        unit = host.systemd.services.hearth-egress;
        file = host.environment.etc."hearth/egress.toml";
      in
      file.mode == "0600"
      && has "/bin/hearth-egress /etc/hearth/egress.toml" unit.serviceConfig.ExecStart
      && unit.unitConfig.ConditionPathExists == "/etc/hearth/egress.toml"
      && unit.serviceConfig.CapabilityBoundingSet == [ "CAP_NET_BIND_SERVICE" ]
      && unit.serviceConfig.NoNewPrivileges;
    "edge: a certificate needs the control plane's yes" =
      lib.hasInfix "ask http://127.0.0.1:8080/api/internal/tls/ask" edge.services.caddy.globalConfig
      && lib.hasInfix "on_demand" edge.services.caddy.extraConfig;
    "host: an egress class reaches the config, apart from the ordinary list" =
      let
        text = classed.environment.etc."hearth/egress.toml".text;
      in
      lib.hasInfix "[[egress.class]]" text
      && lib.hasInfix "*.blob.core.windows.net" text
      && !(lib.hasInfix "blob.core" (builtins.head (lib.splitString "[[egress.class]]" text)));
    "host: egress allowlist reaches the config" =
      let
        text = host.environment.etc."hearth/egress.toml".text;
      in
      has "crates.io" text
      && has "*.github.com" text
      && has "allow = [\"crates.io\",\"*.github.com\"]" text
      && !(has "state_dir" text)
      && !(has "resolver" text);
    "host: the firewall lets a guest reach its proxy and DNS on the TAPs only" =
      let
        tap =
          host.networking.firewall.interfaces."hth+" or {
            allowedTCPPorts = [ ];
            allowedUDPPorts = [ ];
          };
      in
      tap.allowedTCPPorts == [ 53 3128 ]
      && tap.allowedUDPPorts == [ 53 ]
      && !(lib.elem 3128 host.networking.firewall.allowedTCPPorts)
      && !(lib.elem 53 host.networking.firewall.allowedUDPPorts);
    "host on the nftables firewall: the same, in its own syntax" =
      has ''iifname "hth*" tcp dport { 53, 3128 } accept'' nftablesHost.networking.firewall.extraInputRules
      && has ''iifname "hth*" udp dport 53 accept'' nftablesHost.networking.firewall.extraInputRules
      && !(nftablesHost.networking.firewall.interfaces ? "hth+");
    "host without egress: the firewall opens nothing for guests" =
      !(broken.networking.firewall.interfaces ? "hth+");
    "host without egress: no unit and no config" =
      !(broken.systemd.services ? hearth-egress)
      && !(broken.environment.etc ? "hearth/egress.toml");
    "broken host: refused for missing hostId and control plane key" =
      let
        messages = failedAssertions broken;
      in
      lib.any (has "networking.hostId") messages && lib.any (has "controlPlaneKeys") messages;
  };
  failures = lib.attrNames (lib.filterAttrs (_: ok: !ok) checks);
in
{
  ok = failures == [ ];
  inherit failures;
  checked = lib.length (lib.attrNames checks);
}
