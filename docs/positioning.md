# Hearth positioning

Market-facing material leads with outcomes. The three invariants (authority,
durability, isolation) are the proof layer underneath, for the person who
checks. Non-technical buyers buy the consequences, not ZFS or Postgres.

## The one line

> The agent platform where the model can't self-authorize, the work can't
> disappear, and no two people share a boundary.

Either of these works; the sharper one is for a homepage or first slide.

## Outcome layer (lead with this)

| Invariant | Customer words |
|---|---|
| Authority in Postgres | It asks before it does anything that matters — spends, deletes, changes. Nothing happens behind your back. |
| Durability in ZFS | Your work is saved, and you can undo a mistake. |
| Isolation per person | Everyone gets their own space. One person's agent can't touch anyone else's. |

Plain form:

> You get your own machine that works for you. It asks before it does anything
> risky. Your work is never lost. And the people you share it with stay in
> their own lane.

## Proof layer (show on demand)

When someone asks "how do I know?":

> Because the agent cannot approve its own actions, and every one of them is
> written down.

This is a present-tense design claim — true of the contract and code — not a
claim about production track record.

## Tiers — name the substrate

| Tier | Who operates | Substrate | Security story |
|---|---|---|---|
| Hearth Self-Hosted (OSS) | Customer | Customer's NixOS/KVM | Full invariants |
| Hearth Managed | Hearth | Hearth-owned Firecracker + ZFS + Postgres | Full invariants |
| Hearth on Cloudflare (or equivalent) | Hearth | Foreign substrate | Weaker — must be labeled |

- "Managed" means *our hosts, our operation, same guarantees*: we run it on
  our own Firecracker + ZFS + PostgreSQL hosts; you just sign in.
- A foreign-substrate tier is offered only if a real segment demands it, and
  the substrate name goes in the tier name so the downgrade is visible.
- Never use "Hearth Cloud" as a single label that can mean either owned hosts
  or a foreign substrate. "Owned" means controlling the hypervisor and storage
  layer — rented dedicated metal still counts as owned.

## Word-level honesty rules

| Claim type | Example | Status |
|---|---|---|
| Design (what the contract enforces) | "The model can't self-authorize." | True today |
| Track record (what production survived) | "Production-proven." "Guaranteed." | False until physical-host acceptance closes |

- Keep present tense.
- Do not say "guaranteed", "production-proven", "battle-tested", or
  "holds up later" until the full physical-host composition has passed
  acceptance.
- "You can prove what it did" is the safe form of the audit claim.
- Do not say "serverless" (the managed tier is Firecracker guests on hosts you
  run) or "zero VM management" (say "you don't operate it").
- Do not lead with "AI agent platform" — table stakes, buries the wedge.

## Who it's for

Teams that have real state to protect, multiple people on shared machines (so
per-person isolation is felt), and a need for a provable audit trail. Lead
with them in their words: the agent does real work, you can prove what it did,
and it can't bleed into the next person's account.

## Structure

- Homepage, first slide, sales conversation: outcomes only.
- Security questionnaire, technical deep-dive, contract review: the three
  invariants in customer language, plus the substrate-named tiers.

The diagrams, one-codebase framing, and substrate matrix stay internal. The
market only needs the one line, the three promises, and honest tier names.
