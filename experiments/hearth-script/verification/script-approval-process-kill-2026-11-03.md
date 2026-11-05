# Approval before script dispatch: process kill, 2026-11-03

The `killed_control_plane_preserves_approval_before_script_dispatch` test
passed with the restricted `hearth_app` role on macOS ARM64. A separate
control-plane test process approved a parked script child. A test-only
PostgreSQL advisory-lock barrier held the following `tool.started` transaction
before it committed. The parent observed the committed `tool.approved` event,
the blocked transaction, no committed child start, and no external effect,
then sent SIGKILL and joined the child. After releasing the barrier and
waiting for the lease to expire, recovery dispatched once, with one committed
approval and one committed start; the parent finished successfully.

All four process-kill tests passed in that restricted-role run. In a negative
check, a temporary change that tried to reset approved calls to `proposed`
caused recovery to fail because the database rejected the state transition.
The change was restored and the suite rebuilt before the pass. The model,
runner, effect and host snapshot store are fixtures; this is not a production
host or real external API test.

The dirty isolated checkout was based on
`96164af90ef3d8604bc3520803d97caed405afa5`. SHA-256 identities:

```text
8777a0a1858aea8df2b60227fc13791377f02e4e66f34d541dcb869b1154bd9d  tests/builtin_script.rs
911bef3dd58716677d11dd2de64373dd7a13422b3e0f874b2a4d03e7eb312e9e  threads/recovery.rs
05ed98775c2e2f4cc53f04f7e77f225ddab75f9787788395fffeefc703ab4c08  macOS integration test binary
```
