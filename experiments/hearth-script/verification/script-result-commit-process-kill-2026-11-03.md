# Script result commit before process kill, 2026-11-03

The `killed_control_plane_resumes_from_a_committed_script_child_result` test
passed with the restricted `hearth_app` database role on macOS ARM64. A real
child control-plane test process approved a parked script child and ran an
outside-tool fixture that wrote and synced one effect marker. The fixture
runner then blocked at the next script invocation. The test confirmed that the
child's successful `tool.result` was already committed, sent SIGKILL, joined
the child, released the blocked runner, and waited for the child lease to
expire. Recovery resumed the parent to completion without a second effect or
another child result.

The earlier interrupted-effect SIGKILL test passed in the same run. As a
negative check for this boundary, changing recovery to start the script again
instead of resuming from the committed result caused the test to fail because
the parent finished in `failed` rather than `done`. The original code was
restored, rebuilt, and both process-kill tests passed under the restricted role.

The model, runner, external effect and host snapshot store are fixtures;
snapshot bytes and a simulated machine record were recreated for the child
process. This establishes the control-plane process boundary and journal
behavior, not real-ZFS or production-host durability at that boundary.

The dirty isolated checkout was based on
`96164af90ef3d8604bc3520803d97caed405afa5`. SHA-256 identities:

```text
0d0125ec989897a1af79a1a136861d6d9ded94427cfeea095be475caf75050f4  tests/builtin_script.rs
bcc1b500ab260178333a06617a5e6d01d1e6d47b6a86ade24d8538787ef34948  tests/common/mod.rs
90775136108726fc1bd25b3339351ad9d6a7e4149ddbc040398407bb7280b6af  threads/script_exec.rs
0405bd5f4eed6aa078305d2b1bb1ad8521bc78d6c08be680c2aae4b5dae1d0b3  macOS integration test binary
```
