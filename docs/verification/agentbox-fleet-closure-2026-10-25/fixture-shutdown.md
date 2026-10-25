# Private fixture shutdown

The failed fleet was cancelled and both workers joined before shutdown. Successful full Docker inventory showed the collected worker absent and the uncollected worker exited; no provider containers were running. The latter workspace was archived before shutdown. No resource was declared absent from an inspect error.

Both private PostgreSQL database histories and the canonical proposal/seed artifacts are in the mode0600 external health-final-runtime.tar. Each of19 members matched its manifest hash; archive hash is in live-runtime-archive.json. No credential/config/session file is committed.

The task-private control, SSH listener, Hub and Docker services are inactive. The ext4 SSD filesystem was flushed, unmounted and passed all five e2fsck read-only phases. Its Linux NBD client was disconnected before stopping the verified Mac NBD server and both task-owned SSH forwards. The private Mac PostgreSQL server shut down cleanly; its data directory remains.

The updated worker disk was cold-copied with sparse zero extents to external storage. Its complete SHA256 is41d2c919c518d8c3f2f8ff85e2f58f984d83b30dec3c090324aafb3289f1bc56; logical size8589934592, allocated archive1029701632 bytes. Both copies retain the uncollected worker container/files. The original external pre-test disk remains unchanged; it must not be substituted for the new disk and treated as evidence that new resources disappeared. See docker-ssd-final-archive.json and ssd-shutdown.json.

Shared production services, the existing ChatGPT bridge, and the other chat's fcnest builds/services were not stopped. The test canonical guest's separate host shutdown observation is recorded in canonical-settled.json when available; the inactive control database retains its last observation until a future authorized reconciliation.
