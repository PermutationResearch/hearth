# Durable state and the vsock channel

## Durable state (pi-durable)

Work that has to outlive a session lives on the machine's own disk, owned
by a person's Unix account: worktrees, files, local agent data,
intermediate artifacts. The control plane keeps **references** to it, never
the contents (spec 5.2). Each reference holds the machine, owner, path,
kind (`file`, `directory`, `agent_data`, `artifact`), an optional label,
and the thread that made it, when one did.

| Action | Who | API |
| --- | --- | --- |
| List references and thread worktrees | anyone who may view the machine | `GET /api/v1/teams/{team}/machines/{machine}/durable` |
| Record one of your own | anyone who may log in (`machine.ssh`); link only your own thread | `POST …/durable` `{"path","kind","label"?,"thread"?}` |
| Check it | its owner only | `POST …/durable/{id}/check` |
| Forget it (the files stay) | its owner, or anyone who configures the machine | `DELETE …/durable/{id}` |

- **Paths** are plain absolute paths: no `.`, `..`, `//`, trailing `/` or
  control characters. Each names exactly one place. An owner has at most
  one live reference per path on a machine.
- **A check** logs in as the owner, the way the terminal does (a key made
  for that check, a five-minute certificate recorded with `durable=<id>`).
  It records what is there now: a file with its size and, up to 256 MiB,
  its SHA-256; a directory; something else; or missing. It never sees more
  than the owner's permissions allow, and it starts a stopped machine.
- **Thread worktrees** already recorded by Hearth are listed with the
  references.
- **Deletion and clones.** References go with their machine when it is
  deleted. A clone starts without them, since its disk is a new copy.

The machine page shows the list; owners check and forget their own there.

## The vsock channel

Every machine boots with a virtio-vsock device (guest CID 3), backed by a
Unix socket next to its API socket (inside the jail root when jailed). The
NixOS guest image runs sshd on vsock port 22 with the same configuration
and certificate rules.

- On the host: `hearth-host machine connect <name> 22` carries stdin and
  stdout to the guest's sshd. It uses Firecracker's host-initiated
  handshake: `CONNECT 22`, answered by `OK`.
- From the control plane, the host's forced `rpc` command accepts exactly
  `connect <machine> 22` (`SSH_ORIGINAL_COMMAND`); any other port or form is
  refused.
- With `guest_route = "host"` in `control.toml`, every way the control plane
  reaches a machine goes through its host: the WebSocket tunnel, the
  terminal, agent tool calls and durable checks. Each open ticket gets a
  loopback forwarder, and each connection to it is relayed over SSH to the
  host and over vsock to the guest. The control plane then needs no route to
  any host's guest network, which is what several hosts need. The default
  `direct` keeps dialing the guest's address.

What it needs:

- a guest kernel with virtio-vsock (Firecracker's CI kernels have it);
- a guest that listens on vsock port 22. The NixOS image does; other images
  need an equivalent socket unit.

Booted on 2026-10-21 in `fcnest` (aarch64, unjailed,
[evidence](../verification/vsock-boot-2026-10-21/README.md)):

- **What worked.**
  - A guest started with this device and the CI kernel.
  - ssh reached its sshd through `machine connect <name> 22`, and through
    `rpc` with `connect <name> 22`.
- **Two limits found:**
  - **In a jail, long names can't be reached.** The host-side socket path
    holds the machine name twice and must fit in 107 bytes. That allows
    names of up to 16 characters with the default jail base, or 18 with
    `/srv/hearth-jail`. Names may be 40 characters, and the longer ones
    cannot be reached over vsock yet.
  - **On Ubuntu, the units need more.** The service also needs
    `RuntimeDirectory=sshd`. The Ubuntu image does not ship the units yet.

Not run here:

- No jailed machine, and no machine created by hearth-host, has booted
  with the device. The NixOS unit is tested by evaluation only.
- The forwarder listens on 127.0.0.1 for the life of its ticket. A local
  process on the control-plane host could connect to it, but would still
  face the guest's sshd and its certificate rules.
