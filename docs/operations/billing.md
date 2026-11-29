# Billing records and statements

Hearth meters what every machine holds and turns it into a monthly
statement per team. It sends no invoices and takes no payments; a statement
is the record an operator bills from.

## Metering

Every control-plane instance records, once a minute, each machine's vCPUs,
memory and disk, and whether it is running (`usage_samples`, migration 31).

- **Counted once.** The key is machine and minute, so a minute counts once
  whichever instances sampled it.
- **Never changed.** Rows are never updated or deleted, and a deleted
  machine's usage stays billable.
- **Gaps.** Minutes when no instance was running are not metered.
  Statements say so.

## Statements

```bash
hearth-control team bill acme --month 2026-09
```

`GET /api/v1/teams/{team}/billing?month=YYYY-MM` (team admins and owners,
instance admins). `GET /api/v1/billing?month=YYYY-MM` returns every team's
(instance admins). Without `month`, the current UTC month.

| Line | Quantity | When |
| --- | --- | --- |
| compute | vCPU-hours | minutes the machine was running |
| memory | GiB-hours | minutes the machine was running |
| disk | GiB-months | every minute the machine existed |
| models | calls, at the price the model ledger recorded per call | calls finished in the month |

- **Model calls** recorded without a price, or at zero, are counted as
  unpriced, not as free (the usage page's rule).
- **Prices** come from `control.toml`, in millionths of the currency:

  ```toml
  [billing]
  currency = "EUR"
  vcpu_hour_micros = 12000          # 0.012 per vCPU-hour
  mem_gib_hour_micros = 3000
  disk_gib_month_micros = 80000
  ```

  Amounts are exact integer micros, rounded once per line. Without prices,
  quantities are reported at zero amounts.

A hosted price card, and the rate set that expresses it here, is in
[hosted economics](../plans/hosted-economics.md). Note its idle-machine hole:
vCPU-hours accrue only while a machine runs, so a machine that idles for a
month pays disk and costs more than disk.

## Not built

- Invoices, payment, tax, and credits or discounts.
- Pricing per machine size or region.
- Roll-up of old samples. A machine adds 1,440 rows a day: 100 machines
  add about 4.3 million rows a month, served by an index on team and minute.
  Compact old months into totals once statements are final.
