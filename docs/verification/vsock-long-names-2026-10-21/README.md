# Long machine names over vsock in a jail (2026-10-21)

**The defect** (found in [vsock-boot](../vsock-boot-2026-10-21/README.md)).

- **The path is too long.** In a jail, the host reaches a guest's vsock
  socket at:

  ```text
  <jail base>/firecracker/<name>/root/var/lib/hearth/machines/<name>/vsock.sock
  ```

  A Unix socket address holds at most 107 bytes. With the name in the path
  twice, names over 16 characters (default jail base) or over 18
  (`/srv/hearth-jail`) could not be reached. Names may be up to 40.
- **What it broke.**
  - `machine connect`;
  - `rpc` with `connect <name> 22`;
  - with `guest_route = "host"`, every way the control plane reaches a
    machine.
- **The error pointed the wrong way.** It said "(is the machine running?)".

## Fix (`crates/hearth-host/src/vsock.rs`)

- **A long path is reached through its directory.** `connect` opens the
  socket's directory and connects to `/proc/self/fd/<n>/vsock.sock` (about
  30 bytes), the way systemd's `connect_unix_path` does.
  - Paths that fit are connected to directly, as before.
  - A jailed Firecracker binds the short path inside its jail, so nothing
    changes on its side.
- **The hint is narrower.** "(is the machine running?)" now follows only a
  missing socket (`NotFound`) or a refused one (`ConnectionRefused`). Other
  faults are reported as they are.

## Tests (`crates/hearth-host/tests/vsock.rs`, 7 in the file)

| Test | Checks |
|---|---|
| `a_socket_path_too_long_for_an_address_is_reached_through_its_directory` | A 140-byte path. Connecting to it directly fails; `vsock::connect` reaches it, does the handshake and relays. |
| `a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root` | A jailed host (`FakeSys`), a 40-character name, a socket path well over 107 bytes, reached by `Host::connect` and relayed |
| `only_a_missing_or_refusing_socket_suggests_the_machine_is_stopped` | A missing socket gives the hint; a path through a regular file does not |

**How the tests bind a socket at such a path.** The stand-in for
Firecracker cannot bind it directly either. It binds through the directory
too, as a jailed Firecracker in effect does.

**Green, aarch64 `fcnest`.**

- **Before the mutants:** the whole `hearth-host` suite passed. That is 18
  test binaries, including `vsock` 7/7.
- **After them:** `vsock` passed 7/7 again.

### Red proofs: 3/3

Files: `mutants.py`, `run_mutants.py`, `mutants.json`, and excerpts in
`mutant-logs/`.

| Mutant | Caught by |
|---|---|
| `no-short-path`: always connect to the path itself | `a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root` |
| `no-short-path-plain`: the same mutant | `a_socket_path_too_long_for_an_address_is_reached_through_its_directory` |
| `always-suggests-stopped`: the hint for every error | `only_a_missing_or_refusing_socket_suggests_the_machine_is_stopped` |

## Not covered

- **A real jailed Firecracker.** fcnest cannot run the jailer (systemd
  255), so the jailed path was tested with `FakeSys` and a stand-in
  socket. The real binary's long-name refusal was shown on 2026-10-21 with
  a hand-made record ([vsock-boot](../vsock-boot-2026-10-21/README.md)).
- **A very long state root in direct mode.** Firecracker itself binds
  `<root>/machines/<name>/vsock.sock`; at the default root that is 76
  bytes for a 40-character name. A state root over about 70 bytes would
  stop Firecracker binding its sockets. That is not checked up front.
