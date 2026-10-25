# Generated SSH service composition proof

The listener-reset image built successfully but its real guest smoke passed only 12/14 checks. A shortened real-guest diagnostic confirmed the new profile, one effective listener, virtio device 0x0013 and a successful unprivileged AF_VSOCK high-port bind. The kernel/device and old-profile hypotheses did not explain the remaining failure.

NixOS deliberately emits a drop-in for the generated sshd-vsock service. Hearth added ExecStart without clearing the template command. The actual built base.service plus bad-dropin.conf, composed through the generated service alias, makes systemd 260.5's offline verifier report: “Service has more than one ExecStart= setting”. The upstream generator [reuses an existing template or creates one](https://raw.githubusercontent.com/systemd/systemd/v260/src/ssh-generator/ssh-generator.c), then aliases it under the vsock name.

The scratch-only proof used those immutable built files, never activated a service and changed only the copied drop-in. Red exit 1; an empty ExecStart reset followed by Hearth's command passed with exit 0; removing it returned exit 1. See result.json and the three logs. The first attempt could not edit its copied read-only file; only that scratch copy was made writable. Nix store files stayed unchanged.

The source correction is `ExecStart = [ "" "-${config.services.openssh.package}/bin/sshd -i -f /etc/ssh/sshd_config" ];`. The resulting Nix-built fixed-dropin.conf also passes composition with its actual base template. Certificate rules, login dispatcher and fixed root poweroff policy are preserved. The full corrected image and real 14-check smoke are still pending at this checkpoint; parser success is not runtime qualification.
