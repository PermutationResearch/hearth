# Interrupted script effect after a control-plane kill, 2026-11-03

The customer-style `killed_control_plane_does_not_repeat_an_interrupted_script_effect`
test passed with the restricted `hearth_app` database role on macOS ARM64.
It parked an `exec` child for approval, then started a separate control-plane
test process over the same disposable PostgreSQL database. After that process
approved the child, its outside-tool fixture wrote and synced a durable marker
and blocked before returning a result. The parent sent SIGKILL and joined the
child, waited for its lease to expire, and ran recovery. The journal recorded
the child and parent as uncertain, with reconciliation required; the marker
contained one effect and the replacement did not dispatch another.

The test uses a scripted model, local SSH runner surrogate, and a simulated
host snapshot store. Snapshot bytes were copied into the child fixture before
dispatch to represent the shared store; this is not evidence of a real ZFS or
production-host kill at this boundary. The marker is a local external-effect
fixture, not an actual third-party API.

As a negative check, changing the interrupted-call outcome to omit the
reconciliation flag made the same test fail on the missing journal flag. The
original code was restored, rebuilt, and passed with the restricted role.

The dirty isolated checkout was based on
`96164af90ef3d8604bc3520803d97caed405afa5`. SHA-256 identities:

```text
4a389d4a9e60efaaaa60db5c8a77efe32fa98d7ed23d16ddb24a201464a35bc6  tests/builtin_script.rs
bcc1b500ab260178333a06617a5e6d01d1e6d47b6a86ade24d8538787ef34948  tests/common/mod.rs
73912db0d8a9cb6efd98553231b2514afef13c526d4376921f848db8166eacde  threads/calls.rs
8a9e9f95bf49086e67b795fbf2d258f657f025a3d95f6383610a73b5dde7dc02  macOS integration test binary
```
