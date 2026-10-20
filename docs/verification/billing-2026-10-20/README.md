# Billing records and statements (2026-10-20)

Conformance review "Cloud-only: … billing" was not built. Guide:
[billing](../../operations/billing.md).

## What was built

- **Migration 31, `usage_samples`.**
  - One row per machine per minute, with its allocation and whether it was
    running.
  - Insert-only: update, delete and truncate are refused.
  - The key de-duplicates across instances.
- **`src/billing.rs`.**
  - `sample`, which `serve` runs once a minute.
  - `meter` for one team and month, from the samples and `model_calls`.
  - Pricing in integer micros, rounded once per line.
  - Strict `YYYY-MM` months.
- **Interfaces.**
  - `GET /api/v1/teams/{team}/billing` (team admins and instance admins).
  - `GET /api/v1/billing` (instance admins).
  - `hearth-control team bill`.
  - The `[billing]` config prices.

## Results (aarch64 `fcnest`, PostgreSQL 16)

- **Unit tests,** 2/2: strict months, and exact amounts (3 vCPU-hours,
  2.25 GiB-hours and half a GiB-month at set prices).
- **`tests/billing.rs`,** 2/2.
  - Two samplings in one minute give one row per machine.
  - A known September gives the expected quantities and amounts:
    - 90 running minutes on 2 vCPUs and 1.5 GiB;
    - 120 minutes of 10 GiB disk;
    - one priced model call.

    Amounts `[36000, 6750, 1200000, 2500]` micros.
  - The current month counts the real run's model call as unpriced.
  - The samples refuse an update.
  - A member is refused, a team admin reads; every team's statements are
    for the instance admin only; a bad month gets 400.
- **First run red on a real point.** The run's model call is recorded at
  cost 0, not NULL. The statement now counts zero as unpriced, the existing
  usage page's rule.
- **Mutants, each red on its target.**
  - metering without `ON CONFLICT` (a second sample in the minute fails);
  - compute billed while stopped;
  - statements readable by members.

## Not covered

- Invoices, payments, taxes and roll-ups (listed in the guide).
- A month metered by `serve` in real time. The test samples directly and
  seeds known rows.
