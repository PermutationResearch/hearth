# Completed build-VM storage cutover

Decision ABX-OPS-1: approved by the owner. Human reply: “Coordinate and migrate safely.” Authorization covered coordination with Compare nanocode and heart.sh and verified cold-copy migration with the existing Lima disk path preserved.

Status: migration and boot verification complete. The builder was stopped normally and released to the coordinating chat on 2026-10-25 at 01:19:57 EDT after all required builds/tests finished. The separate final Firecracker guest smoke is tracked in the completion audit.

## Executed result

- The named chat released fcnest, an actual build-process inventory was empty, and normal shutdown completed before copying.
- The 20 GiB original, immutable external cold backup and separate APFS working clone matched SHA256 `446c819b2a93ad018e5ae2c1c19bab437f3a3ea6c1bd25cbbf55a29963331d20`. Original identity and stopped state stayed unchanged through verification.
- `/Users/cno/.lima/fcnest/disk` now links to `/Volumes/HearthVM/abx-01a16eaa/fcnest-storage/disk.working`. The redundant Mac original was released only after both full external copies verified.
- Lima configuration and VM-identity hashes are unchanged. Existing workspace/build cache, PostgreSQL, Cargo 1.99.1 and Nix 2.35.3 checks passed after boot. No guest disk-size or configuration change was made.
- Mac free space rose from about 2.3 GiB to about 19 GiB; the release-time check showed about 18 GiB. Guest free space was about 3 GiB after removing only our redundant unrooted image outputs, whose verified external/host copies remain. Another workspace's rooted image was untouched.
- The failed earlier backup candidate was explicitly rejected after a VM restart and removed only as unqualified task staging. Its failure receipt is preserved.

Exact evidence: [migration receipt](../verification/agentbox-fleet-2026-10-24/build-vm-migration.json). The procedure scripts and original verified-backup receipt remain privately beside the cold backup. Cold metadata-heavy image builds were slow on the external storage; measured disk waits are recorded without claiming a uniquely isolated performance cause.

## Operation and rollback

Keep the HearthVM volume mounted before starting fcnest. Keep `disk.cold` read-only; it is the stopped pre-cutover snapshot, not a continuously updated backup. Later writes and hash changes in `disk.working` are expected. The existing stop-when-idle and Mac 4 GiB reserve rules still apply.

For rollback, stop fcnest first. Preserve its current working disk if later work must be retained, then create a separate working clone from the verified cold backup and restore the stable symlink to that clone. Never boot or overwrite the cold backup itself. Source remains authoritative in the Mac checkout; new qualification images and evidence are retained separately from the cold snapshot.
