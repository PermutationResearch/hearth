| operation | hearth |
|---|---|
| cold machine start (create+start to SSH) | 26254.0 / 26936.9 (n=20) |
|   machine create | 7244.8 / 7331.5 (n=20) |
|   machine start to SSH | 18961.5 / 19693.1 (n=20) |
| wake of a stopped machine | 20073.7 / 20800.2 (n=20) |
| SSH cert + first command (running) | 217.5 / 304.1 (n=20) |
| agent tool call, journaled | 439.6 / 467.4 (n=20) |
| checkpoint (ZFS snapshot) | 14.3 / 14.9 (n=20) |
| restore to checkpoint | 338.8 / 375.6 (n=10) |
| console thread open to first event | 3.8 / 5.1 (n=20) |
