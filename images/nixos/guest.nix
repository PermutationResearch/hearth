# NixOS as a Hearth machine. hearth-host owns the per-machine identity it
# writes into the disk at create/clone time (/etc/hostname, /etc/machine-id,
# SSH host keys, root's forced poweroff key), so this module must not manage those.
{
  config,
  lib,
  pkgs,
  modulesPath,
  ...
}:
{
  imports = [ "${modulesPath}/profiles/minimal.nix" ];

  options.services.hearth.scriptRunner.package = lib.mkOption {
    type = lib.types.nullOr lib.types.package;
    default = null;
    description = "Optional Hearth script runner package containing bin/hearth-script; does not enable exec.";
  };

  config = {

  # Firecracker loads the kernel directly; the root ext4 is /dev/vda, mounted
  # read-write by the kernel, and the kernel runs /sbin/init (stage 2).
  boot.kernel.enable = false;
  boot.initrd.enable = false;
  boot.loader.grub.enable = false;
  fileSystems."/" = {
    device = "/dev/vda";
    fsType = "ext4";
  };
  # The root disk is a sparse zvol: blocks a guest deletes return to the host
  # pool only when the guest trims them and the host passes discards on
  # (HEARTH_BLOCK_DISCARD, Firecracker v1.17.0+). Persistent, so a machine that
  # was stopped when a run was due trims soon after its next start.
  services.fstrim = {
    enable = true;
    interval = "daily";
  };
  systemd.timers.fstrim.timerConfig.Persistent = true;

  # The image's store paths are registered with the Nix database on first boot,
  # so nix and nixos-rebuild work inside the machine.
  boot.postBootCommands = ''
    if [ -f /nix-path-registration ]; then
      ${config.nix.package.out}/bin/nix-store --load-db < /nix-path-registration
      rm /nix-path-registration
    fi
  '';

  # Empty hostName: NixOS leaves /etc/hostname to hearth-host.
  networking.hostName = "";
  networking.useDHCP = false;
  # The NixOS firewall unit fails under the CI kernel (most likely missing
  # netfilter support), and a machine's traffic is already confined to its
  # host-side /30 TAP.
  # Filtering belongs on the host, where the guest cannot change it.
  networking.firewall.enable = false;
  networking.usePredictableInterfaceNames = false;

  # NTP has no route out: a guest's TAP accepts only the proxy and DNS, and that
  # is the design, so timesyncd could never sync. The clock comes from the VMM at
  # boot (docs/decisions/guest-egress.md).
  services.timesyncd.enable = false;
  networking.timeServers = lib.mkForce [ ];

  # Same convention as Firecracker's fcnet-setup.sh: the guest MAC is
  # 06:00:<ipv4 bytes>, and the address is the second of a /30.
  #
  # Egress (docs/plans/guest-egress.md): only when the host proxies this
  # machine does its kernel command line carry `hearth.egress=1`. Then the
  # host end of the /30 becomes the default route, the resolver, and the
  # proxy. The proxy address goes to /run/hearth/egress.env, which
  # hearth-host's login dispatcher hands to agent commands (they start from
  # `env -i`), to systemd for services started later (nix-daemon), and to
  # login shells through environment.extraInit. Without the flag the guest
  # keeps no route, as before, so nothing waits on a proxy that is not there.
  systemd.services.hearth-net = {
    description = "Configure eth0 from its Hearth MAC address";
    wantedBy = [ "multi-user.target" ];
    before = [
      "network.target"
      "sshd.service"
      "nix-daemon.service"
    ];
    wants = [ "network.target" ];
    after = [
      "sys-subsystem-net-devices-eth0.device"
      "resolvconf.service"
    ];
    bindsTo = [ "sys-subsystem-net-devices-eth0.device" ];
    path = [
      pkgs.iproute2
      pkgs.coreutils
      config.networking.resolvconf.package
      config.systemd.package
    ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
    };
    script = ''
      mac=$(cat /sys/class/net/eth0/address)
      case "$mac" in
        06:00:*) ;;
        *) echo "eth0 MAC $mac is not a Hearth address" >&2; exit 1 ;;
      esac
      IFS=: read -r _ _ a b c d <<< "$mac"
      ip addr replace "$((16#$a)).$((16#$b)).$((16#$c)).$((16#$d))/30" dev eth0
      ip link set eth0 up

      case " $(cat /proc/cmdline) " in
        *" hearth.egress=1 "*) ;;
        *) exit 0 ;;
      esac
      host="$((16#$a)).$((16#$b)).$((16#$c)).$((16#$d - 1))"
      proxy="http://$host:3128"
      ip route replace default via "$host" dev eth0
      printf 'nameserver %s\n' "$host" | resolvconf -a eth0
      install -d -m 0755 -o root -g root /run/hearth
      printf '%s\n' "$proxy" > /run/hearth/egress.env.new
      chmod 0644 /run/hearth/egress.env.new
      mv -f /run/hearth/egress.env.new /run/hearth/egress.env
      systemctl set-environment \
        "http_proxy=$proxy" "https_proxy=$proxy" "HTTP_PROXY=$proxy" "HTTPS_PROXY=$proxy" \
        "no_proxy=localhost,127.0.0.1" "NO_PROXY=localhost,127.0.0.1"
    '';
  };

  # Login shells read the same file the dispatcher does, with the same check.
  environment.extraInit = ''
    if [ -f /run/hearth/egress.env ] && [ ! -L /run/hearth/egress.env ]; then
      hearth_proxy=
      read -r hearth_proxy < /run/hearth/egress.env || true
      case "$hearth_proxy" in
        http://172.30.*:3128)
          export http_proxy="$hearth_proxy" https_proxy="$hearth_proxy"
          export HTTP_PROXY="$hearth_proxy" HTTPS_PROXY="$hearth_proxy"
          export no_proxy=localhost,127.0.0.1 NO_PROXY=localhost,127.0.0.1
          ;;
      esac
      unset hearth_proxy
    fi
  '';

  services.openssh = {
    enable = true;
    settings = {
      PermitRootLogin = "forced-commands-only";
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      # Nothing from a person's SSH environment or rc may run before the
      # managed login dispatcher has denied privilege gains for every session.
      PermitUserEnvironment = false;
      PermitUserRC = false;
      # Certificate login, same as hearth-host's sshd_config.d drop-in for other
      # guests (NixOS does not read that directory). hearth-host writes or
      # removes both files per machine; when they are absent no certificate is
      # accepted. These must be `settings`, not `extraConfig`: the module emits
      # `AuthorizedPrincipalsFile none` by default, and sshd keeps the first value.
      TrustedUserCAKeys = "/etc/ssh/hearth_user_ca.pub";
      AuthorizedPrincipalsFile = "/etc/ssh/hearth_principals/%u";
      # Hearth opens one connection per tool call: allow many to authenticate
      # at once (hearth-host's SSHD_DROPIN has the same line and the reason).
      MaxStartups = "64:30:128";
    };
    # Key logins read root's file only (the fixed poweroff key hearth-host writes),
    # never a home's ~/.ssh/authorized_keys: people sign in with certificates.
    # Same as hearth-host's 00-hearth-keys.conf drop-in for other guests.
    authorizedKeysInHomedir = false;
    authorizedKeysFiles = lib.mkForce [ "/root/.ssh/authorized_keys" ];
  };

  # The same sshd on vsock port 22, one process per connection: the host's
  # channel into the machine (`hearth-host machine connect <name> 22`), which
  # needs no guest network. Same configuration, same certificate rules.
  systemd.sockets.sshd-vsock = {
    description = "SSH over vsock";
    wantedBy = [ "sockets.target" ];
    # systemd-ssh-generator may already provide this socket. Reset inherited
    # listeners before adding ours so the same address is not bound twice.
    listenStreams = [ "" "vsock::22" ];
    socketConfig.Accept = true;
  };
  systemd.services."sshd-vsock@" = {
    description = "SSH over vsock (one connection)";
    serviceConfig = {
      # Replace the generated template's command rather than appending a
      # second ExecStart, which systemd rejects for a per-connection service.
      ExecStart = [ "" "-${config.services.openssh.package}/bin/sshd -i -f /etc/ssh/sshd_config" ];
      StandardInput = "socket";
      StandardError = "journal";
    };
  };

  # People log in to their own accounts, which hearth-host writes into
  # /etc/passwd at every start, so users stay mutable. Guest logins have no
  # privilege-escalation service; root work belongs to fixed host helpers.
  users.mutableUsers = true;
  users.users.root.hashedPassword = "!";
  security.sudo.enable = false;

  # Provide a Rust and TypeScript development baseline on the non-login PATH.
  # Guest egress remains disabled; dependencies must already be available locally.
  environment.systemPackages = with pkgs; [
    git
    bash
    coreutils
    util-linux
    python3
    rustc
    cargo
    rust-analyzer
    nodejs
    typescript
    typescript-language-server
  ];

  # The control plane invokes this fixed path. Keep the executable in the
  # immutable Nix store; no guest user chooses the command or its location.
  systemd.tmpfiles.rules = lib.optionals (config.services.hearth.scriptRunner.package != null) [
    "d /usr/local 0755 root root -"
    "d /usr/local/libexec 0755 root root -"
    "L+ /usr/local/libexec/hearth-script - - - - ${config.services.hearth.scriptRunner.package}/bin/hearth-script"
  ];

  nix.settings.experimental-features = [
    "nix-command"
    "flakes"
  ];

  system.stateVersion = "26.05";
  };
}
