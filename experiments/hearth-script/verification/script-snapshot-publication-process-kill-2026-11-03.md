# Snapshot publication before process kill, 2026-11-03

The `killed_control_plane_does_not_dispatch_an_uncommitted_snapshot` test
passed with the restricted `hearth_app` database role on macOS ARM64. A
separate control-plane test process began a customer script and paused after
its simulated host had published snapshot bytes but before the host response
returned to the journal transaction. The parent observed the bytes, one live
publication reservation, no committed snapshot or child-proposal events, and
no external effect. It sent SIGKILL and joined the child, then waited for the
lease to expire and invoked recovery.

Recovery removed the abandoned reservation, restarted the uncommitted script
up to a fresh approval request, and did not dispatch the tool. After approval,
the effect ran once and the parent completed. Readiness is signaled only after
the fixture has published its complete marker. The two other process-kill tests
passed in the same restricted-role run.

As a negative check, disabling both stale-reservation cleanup paths caused
the test to fail with one remaining reservation. The recovery code was
restored, rebuilt, and the three process-kill tests passed. The model, runner,
effect and snapshot host are fixtures; this does not test process termination
against a real ZFS host or an external API.

The dirty isolated checkout was based on
`96164af90ef3d8604bc3520803d97caed405afa5`. SHA-256 identities:

```text
592cc01059eef4096e68fe2348c12b06d44586e477c88722d6922f1932cec69a  tests/builtin_script.rs
bcc1b500ab260178333a06617a5e6d01d1e6d47b6a86ade24d8538787ef34948  tests/common/mod.rs
911bef3dd58716677d11dd2de64373dd7a13422b3e0f874b2a4d03e7eb312e9e  threads/recovery.rs
2ac8d5af369d8e5b2ca35b6637f228a1b5ad26b410a1150ebd509ad081482630  macOS integration test binary
```
