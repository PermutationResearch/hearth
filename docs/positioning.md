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
- Do not say "open source". The licence is MIT with an OpenAI/Anthropic rider
  and is not OSI-approved (`plans/hearth-cloud.md`). Say "auditable
  source" or "source-available". If the licence ever changes, change it here
  in the same commit.
- Do not say "all software" or "your models at full speed". Say "any Linux
  software that fits a machine" and "your endpoint, your key, your hardware".
- Do not say "host your apps publicly" until permanent hosting ships. Today
  `expose_port` is minutes, signed-in and revocable.

## Who it's for

Teams that have real state to protect, multiple people on shared machines (so
per-person isolation is felt), and a need for a provable audit trail. Lead
with them in their words: the agent does real work, you can prove what it did,
and it can't bleed into the next person's account.

## What you run on it

The machine is the product; the software is the customer's to choose. Any
Linux software that fits a VM runs in its own machine — a forge, a photo
library, a document archive, a password manager, a dev box — with its own
disk, its own address and its own snapshot history. Models are chosen the same
way: `[[models]]` points at any Anthropic-, OpenAI-compatible or
Responses-shaped endpoint, so a vLLM or Ollama box in the customer's own rack
is a config line. Model calls leave from the control plane, never from the
guest, so a guest holds no provider key.

**The objection this answers.** Self-hosting does not fail for lack of
software. It fails on maintenance: an upgrade breaks the database, and nobody
remembers the state before it. Hearth makes the upgrade reversible — check
point, upgrade, restore if it breaks — and the agent that did it is the same
agent that wrote every command into the journal. The claim is not "we can run
your software". It is "you can undo the day it broke".

**Vision and revenue are different sentences.**

| Layer | Sentence | Who |
|---|---|---|
| Vision | One person, one box, their software, their models, their keys | The crowd that repeats it |
| Revenue | A team with real state, one machine per person, per-person isolation, a provable trail | The person who signs |
| Proof | Checkpoint, upgrade, break, restore, read the journal entry | The reviewer who has to say yes |

Sell the vision to the people who will repeat it and isolation plus audit to
the people who sign. Never merge them into one sentence: "personal software
for everyone" prices the product against free container managers.

**The proof is a catalogue, not a paragraph.** Ten recipes, each a tested file
with the machine size, the install command, the port and the
checkpoint-then-upgrade line, generated into one page: Nextcloud, Gitea,
Immich, Paperless-ngx, Home Assistant, Uptime Kuma, Grafana, Vaultwarden,
PostgreSQL, a plain dev box. Each one is the same three moves, which is the
whole pitch.

**What has to be true before any of this is said.** Guests have no outbound
network today, so nothing can be installed or upgraded: guest egress is the
next PR (`plans/guest-egress.md`). Permanent hosting is the one after
that. The catalogue is written against both, not before them.

## Structure

- Homepage, first slide, sales conversation: outcomes only.
- Security questionnaire, technical deep-dive, contract review: the three
  invariants in customer language, plus the substrate-named tiers.

The diagrams, one-codebase framing, and substrate matrix stay internal. The
market only needs the one line, the three promises, and honest tier names.
