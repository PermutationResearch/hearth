# Original deadline and same-binary isolation

The original `fleet_tools::approved_creation_is_bound_to_the_current_coordinator_and_person` 10-second idle wait was left unchanged. The committed ecda44b fleet-tools executable passed the selected test, all eight tests in default parallel mode, all eight serially, and a later default parallel pass. The original stall was not reproduced. There is no demonstrated deadlock fix or proved sole cause.

An independent storage isolation used byte-identical archived Linux test executables, verified by SHA-256. A task-private PostgreSQL 16.14 server on Mac SSD was reached through a loopback-only SSH forward; credentials remained in mode-0600 task files. Each trusted executable ran from an existing executable-enabled user tmpfs in Linux, then was removed after the process joined. Shared services and databases were unchanged. No deadlines, fixtures, code, concurrency defaults, or test assertions changed.

- Telemetry's previously failing lease recovery case: 1/1 passed, 5.59 seconds.
- The same telemetry binary, default parallel: 6/6 passed, 5.57 seconds.
- The same routines binary, default parallel: 9/9 passed, 21.05 seconds.
- The original fleet-tools binary, default parallel: 8/8 passed, 21.58 seconds.

Earlier HDD-backed default-parallel telemetry (5 passed, 1 failed, 256.89 seconds) and routines (7 passed, 2 failed, 348.49 seconds) failures remain in the stable external archive. Those runs reported lost leases during high IO pressure; the telemetry fixture uses a 1.5-second lease. The comparison supports an environmental contribution, but PostgreSQL version, executable placement, and competing IO also differ. It does not isolate a single cause. The first composed physical attempt used Linux PostgreSQL 18 and lost leases during about 98% IO pressure with WAL synchronization waits. Its database and stopped workers were retained. The subsequent composed retry uses a preserved copy on durable SSD PostgreSQL 16 through a loopback-only SSH forward; this database placement/version change is part of its conditions.

The broader workspace test invocation was interrupted at the VM storage reserve before running tests. Bounded compiled test groups and the provider/home-executor suites provide separate evidence; none should be described as one passing full workspace test command.
