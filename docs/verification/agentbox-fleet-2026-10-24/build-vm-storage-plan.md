# Verified build-VM storage cutover

The approved procedure and rollback are in [the storage plan](../../plans/agentbox-build-vm-storage.md). The owner approved “Coordinate and migrate safely.”

The named chat released fcnest. With the VM stopped, the original disk, read-only external cold backup and separate APFS working clone matched SHA256 `446c819b2a93ad018e5ae2c1c19bab437f3a3ea6c1bd25cbbf55a29963331d20`. Source identity stayed unchanged. The stable Lima disk path now links to the external working copy; configuration and VM identity hashes are unchanged. Existing workspace, build cache, PostgreSQL, Cargo and Nix boot checks passed. Mac free space rose to about 19 GiB. [Exact receipt](build-vm-migration.json).

The cold backup remains read-only and must be retained for rollback. The rejected earlier candidate was removed only as task staging; its failure receipt remains. The VM is reserved for the final image build and focused source-drift checks, then will be released to the coordinating chat. The separate hearth VM services stayed active.
