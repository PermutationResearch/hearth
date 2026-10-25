- 2026-10-24T23:57:34Z [manual] 2026-10-24: sandboxed limactl inventory falsely reported fcnest Broken. Elevated read-only inventory showed Running. Later kernel logs established a distinct global OOM during concurrent Rust/Nix work. Idle build VM memory raised 2.5->4GiB with config backup; fstrim reclaimed host space. Isolated26-test release run then passed. No live Hearth VM accessed.
  - Working directory: /private/tmp/hearth-universal-implementation

- Linux build VM does not have ripgrep on its default PATH. A progress probe reported `rg: command not found`; retried the read-only process inventory with grep. Source searches on the host continue to use rg.
