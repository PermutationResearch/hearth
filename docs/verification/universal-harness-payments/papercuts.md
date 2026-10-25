- 2026-10-24T23:57:34Z [manual] 2026-10-24: sandboxed limactl inventory falsely reported fcnest Broken. Elevated read-only inventory showed Running. Later kernel logs established a distinct global OOM during concurrent Rust/Nix work. Idle build VM memory raised 2.5->4GiB with config backup; fstrim reclaimed host space. Isolated26-test release run then passed. No live Hearth VM accessed.
  - Working directory: /private/tmp/hearth-universal-implementation

- Linux build VM does not have ripgrep on its default PATH. A progress probe reported `rg: command not found`; retried the read-only process inventory with grep. Source searches on the host continue to use rg.
- 2026-10-25T00:34:36Z [manual] Continuation: first Linux runtime probe found fcnest Stopped, not Broken; started only the disposable build VM. A broad search inside generated mppx JS produced oversized output; use exact SDK source paths and exclude generated/minified HTML.
  - Working directory: /private/tmp/hearth-universal-implementation
- 2026-10-25T00:48:05Z [manual] SDK peer readiness probe hit sandbox listen EPERM on127.0.0.1 before any test assertion, followed by cleanup EPIPE; rerunning with explicit local-listener permission and joining the peer. No live service or funds were involved.
  - Working directory: /private/tmp/hearth-universal-implementation
- 2026-10-25T03:44:02Z [manual] Live qualification: exFAT dependency imports took about70s before network I/O; no bounded-helper timeout was demonstrated. An isolated pinned SSD dependency tree removed that infrastructure delay; shared caches were preserved. Initial preflight fixture assumed JSON on every HTTP request and threw on an empty body. Failure evidence is retained; corrected fixture cleanup joins owned work. No live payment occurred.
  - Working directory: /private/tmp/hearth-universal-implementation
