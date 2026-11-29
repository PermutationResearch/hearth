# Hosted Hearth: cost, allowances and the price card

**Status:** estimates, 2026-11-02. This is the separate economic model that
[`ARCHITECTURE.md`](../ARCHITECTURE.md) keeps out of the canonical
specification ("hosted pricing, utilization forecasts, subscription allowances,
overage rates and margin estimates remain outside … until measured results
support a separate economic model"). Nothing here is measured on a running
hosted install: server prices are list prices checked 2026-11-02, and machine
density comes from Hearth's own placement model. Gates below say what would
turn these into measurements.

The self-hosted product is unaffected by everything in this page. Nothing here
belongs in `control.toml` for a customer running their own instance.

## The finding

Three numbers decide the business:

- **$2.40** — one default machine (2 vCPU, 1 GiB, 16 GiB) for a month, on a
  $66 bare-metal server that holds 29 of them.
- **$0.0024–$0.087** — one agent turn in inference, depending on the model.
- **$20–$200** — what every competitor charges, at roughly **1:1 with API list
  price**, with the allowance unpublished.

So the machine is cheap, the tokens are the product, and the market's flat
prices are a bet that the median user spends less than the price. Hearth cannot
win by bundling more tokens than the labs: they own the model and subsidize the
client. Hearth can win by owning the machine and publishing the meter.

## What things cost

**Infrastructure**, from list prices and the placement rules in
[placement and quotas](../operations/placement-and-quotas.md)
(`vcpu_overcommit = 4.0`, `mem_overcommit = 1.0`, `disk_overcommit = 1.0`,
`host_reserved_mem_mib = 1024`; default machine 2 vCPU / 1024 MiB / 16 GiB):

| Server | $/month | Default machines | $/machine-month |
|---|---|---|---|
| Hetzner EX44 (i5-13500, 20 threads, 64 GB, 2×512 GB NVMe) | 66 | 29 (disk-bound) | **2.28** |
| Hetzner EX63 (28 threads, 64 GB, 2×1 TB) | 167 | 56 | 2.98 |
| Hetzner AX42 (16 threads, 64 GB, 2×512 GB) | 111 | 29 | 3.82 |
| Scaleway EM-A610R (12 threads, 32 GB) | 45 | 24 | 1.86 |

Plan on **$2.90 per active seat** at one machine each, plus $0.50 of offsite
backup. Adding hosts is cheaper than buying a bigger one: four EX44s cost $264
and hold 116 machines, while one AX102 costs $290 and holds 64.

**Inference**, per agent turn with prompt caching (35k cached + 10k fresh input,
2k output), at list prices:

| Model | $/turn | 100 turns/mo | 440 turns/mo |
|---|---|---|---|
| Haiku 5.5 | 0.0024 | 0.24 | 1.03 |
| Grok 4.3 | 0.0245 | 2.45 | 10.78 |
| Sonnet 5.5 | 0.0435 | 4.35 | 19.14 |
| Opus 5.5 | 0.0870 | 8.70 | 38.28 |

A 440-turn month is a heavy user; 100 turns is a light one. The spread between
models (36×) is larger than the spread between any two server options (2.4×),
which is why every allowance must be expressed in **dollars of tokens**, not
turns or messages.

## What the competition sells

Checked 2026-11-02.

| Plan | Price | Included | Published allowance |
|---|---|---|---|
| X Subscription Plus | $8/mo | Grok chat, Cursor base, Grok API access | "shared AI usage pool", no figure |
| X Subscription Premium | $30/mo | 4× Plus, Grok Bot, cloud agents, Cursor | no figure |
| X Subscription Super / Ultra | $100 / $200 | 15× / 50× Plus | no figure |
| Claude Pro | $20/mo | Claude Code, 1× per 5 h and weekly | no figure |
| Claude Max | $100/mo | 5× Pro plus **$100/mo API credits** | multiples; $100 explicit |
| Claude Ultra | $200/mo | 10× weekly, no 5-hour limit, **$200 credits** | multiples; $200 explicit |
| Claude Team / Enterprise | $25/seat / $20/seat + usage at API rates | pooled | usage metered |
| Anthropic Managed Agents | **$0.08/session-hour** | agent runtime | published |

Two conclusions:

- **Anthropic's credits are the only published exchange rate, and it is 1:1.**
  $100 buys $100 of tokens at list. Everything else is a multiple of an
  unpublished base, which is the same thing as a cap tuned to their gross
  margin.
- **The runtime price is a fair benchmark for the machine.** $0.08 per
  session-hour equals Hearth's $2.40 machine-month at **30 hours of use a
  month** — one hour a day. Above that we are cheaper per active hour (at 100
  h/month, $0.024); below it we are dearer, because our machine persists.

## The price card we should start from

Recommended; the owner sets the final numbers.

| Plan | Price | Includes | Notes |
|---|---|---|---|
| Solo | $19/mo | 1 machine (2 vCPU, 2 GiB, 16 GiB), bring your own model key, 30-day history | Loss leader below ~500 seats |
| Team | $39/seat/mo | 2 machines, **$20/mo model credit**, top-ups at list, 12-month history | The default offer |
| Enterprise | $99/seat/mo | 4 machines, tokens at cost billed monthly, DPA, audit-chain export, SSO, region pin | The buyer who cannot send code to a vendor |
| Extra machine | $4/mo headless, $9/mo with a desktop | Any plan | Priced to cover the machine plus its share |
| Desktop live view | included | Capped viewer-hours until compressed encoding lands | See G2 |

Margin per seat, with a half-time engineer at $4,000/month spread across seats
and 3% card fees:

| Plan | 100 seats | 500 seats | 2,000 seats |
|---|---|---|---|
| Solo $19, one machine, BYO key | −$25 (−137%) | +$7 (+40%) | +$13 (+73%) |
| Team $39, median token use ($10.87) | −$19 (−50%) | +$13 (+36%) | +$19 (+52%) |
| Team $39, every seat heavy ($19.14) | −$27 (−72%) | +$5 (+14%) | +$11 (+30%) |
| Enterprise $99, tokens at cost | +$46 | +$78 | +$84 |

**Read that table as: below 500 seats, hosted Hearth cannot pay for one
part-time engineer.** Labor, not servers or tokens, is what makes small hosting
uneconomic, and it is why the launch should either start above that line
(team sales, not self-serve) or start as BYO-key hosting where the customer
carries the token bill.

## How a workspace would bill it

`[billing]` today prices vCPU-hours, GiB-hours, GiB-months and model calls
([billing](../operations/billing.md)). A rate set that recovers roughly $4.00
for a default machine running continuously:

```toml
[billing]
currency = "USD"
vcpu_hour_micros = 1500        # 0.0015 per vCPU-hour
mem_gib_hour_micros = 1400     # 0.0014 per GiB-hour
disk_gib_month_micros = 50000  # 0.05 per GiB-month
```

**That set has a hole.** vCPU-hours and memory-hours accrue only while the
machine runs, so a machine that idles for a month pays $0.80 in disk and costs
$2.40. Hearth sells a *persistent* machine, so the billable unit should be the
machine-month:

- either add a `machine_month_micros` line beside the others in
  `crates/hearth-control/src/billing.rs` and `[billing]`, charged for every
  machine that exists;
- or set the included-machine allowance per plan and meter only above it.

The second needs no schema change and matches the price card above. Choose one
before the first hosted invoice.

## Allowances, caps, and what to publish

- **Cap formula.** `credit = seat price − infrastructure − ops share − target
  margin`. At $39 and 500 seats that is about $20, which is why the credit is
  $20 and not $50.
- **Top-ups at list price, no markup.** Selling tokens at a margin invites the
  labs' price war; passing them through keeps the customer's bill honest and
  our risk bounded.
- **Never unlimited.** No hosted plan may promise unlimited inference.
- **Publish the meter, not just the cap.** Per-turn token counts, a live usage
  page, and the cap in dollars. The market's opacity is the opening: every
  competitor above sells a multiple of an undisclosed number.
- **No training on customer content**, stated as a term, not a default. This is
  the one subsidy we will not take, and it explains why our token allowances
  are smaller than a lab's.

## Three costs that get forgotten

- **Desktop bandwidth.** The live view uses raw VNC encoding, about 4 MB per
  full frame ([in-machine desktop](in-machine-desktop.md)); at 10 fps that is
  ~320 Mbit/s per viewer, enough to saturate a 1 Gbit/s host with three of
  them. Compressed encoding is a prerequisite for selling desktops, not a
  polish item.
- **Ops labor.** Above.
- **Runaway turns.** At Opus/Fable rates one stuck loop costs $0.20 a turn. A
  per-seat daily ceiling belongs in the product; the per-thread
  `token_budget` already exists and is not a seat-level limit.

## Before we sell it

| Gate | What it settles |
|---|---|
| G1 | One week of samples on a real host at 29 machines and 10 concurrent turns, replacing the placement-model estimate with a measured cost per active seat |
| G2 | Compressed VNC encoding, with the viewer bandwidth measured |
| G3 | A seat-level token ceiling (daily and monthly), journalled like every other limit |
| G4 | A usage page: tokens per turn, spend per seat, cap remaining (`gateway_meter.rs` already records input, cached and output tokens) |
| G5 | A hosted deployment and support runbook, including a restore drill from the offsite backup |
| G6 | A decision on idle-machine billing (the hole above) and a first invoice that proves the statement |

## Open decisions for the owner

| ID | Decision | Recommended |
|---|---|---|
| HE-1 | The three price points and the currency | $19 / $39 / $99, USD |
| HE-2 | Machine-month line, or included machine plus metered overage | Included machine, $4 per extra |
| HE-3 | Bundle tokens at launch, or BYO key only | BYO at launch; the $20 credit once the meter page ships (G4) |
| HE-4 | Desktop allowance | Included, capped per viewer-hours until G2 |
| HE-5 | Regions and data residency | One region at launch; residency is an Enterprise line |

## Sources, checked 2026-11-02

- Servers: [Hetzner EX44](https://www.hetzner.com/dedicated-rootserver/ex44/),
  [AX42](https://www.hetzner.com/dedicated-rootserver/ax42/),
  [EX63](https://www.hetzner.com/dedicated-rootserver/ex63/),
  [AX102](https://www.hetzner.com/dedicated-rootserver/ax102/),
  [Scaleway Elastic Metal](https://www.scaleway.com/en/pricing/elastic-metal/).
  Excluding VAT; EUR→USD 1.1186.
- Models: [xAI API pricing](https://docs.x.ai/developers/pricing),
  [Claude pricing](https://claude.com/pricing).
- Plans: [claude.com/pricing](https://claude.com/pricing),
  [cursor.com/pricing](https://cursor.com/pricing), and the vendor-wording
  reading at [limitdex](https://limitdex.com/grok-usage-limits).
- Exchange rate: ECB reference, 2026-11-02.

List prices move (Hetzner adjusted in June 2026); rerun the numbers before
quoting a customer.
