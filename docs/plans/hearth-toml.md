# Per-repo environments: `.hearth.toml`

**Status:** proposed, 2026-11-03. Not sequenced: the owner places it. It
needs [guest egress](guest-egress.md) (setup installs packages) and builds on
`expose_port` previews. The name "recipes" is already taken by
[agent reach](agent-reach.md) sequence 5 (ten tested install files for
software a person runs). This plan covers something else: one file in a
repository that says how to bring that repository up for an agent.

## The shape

A repository may carry `.hearth.toml` at its root:

```toml
[setup]                       # runs once per seed, in the guest, as the person
steps = ["npm ci", "npm run db:migrate", "npm run db:seed"]

[services.api]                # a process the agent may start and the person may preview
run  = "npm run dev"
port = 3000

[accessories.database]        # a dependency the environment provides
kind = "postgres"             # one kind first; others when a repository needs them

[env]                         # injected into the agent's shell and services
DATABASE_URL = "${accessories.database.url}"
API_URL      = "${services.api.url}"
```

`deny_unknown_fields`: a misspelt key is an error naming the key, as in
`egress.toml`.

## Four parts

**1. The recipe is untrusted input.** It comes from the repository, so it gets
the posture Hearth already applies to repository settings. The Claude adapter
runs with `settingSources: []` (`adapters/acp/claude.ts:21`), and its
qualification test checks that malformed repository settings cannot fake
isolation (`adapters/acp/qualification/claude-config-native.test.ts:71`). For
`.hearth.toml` that means:

- `setup.steps` run **inside the machine** as the person, with exactly the
  network the egress allowlist gives that machine and no credentials. They
  can do anything the agent could do in a shell, and nothing more.
- The file cannot change anything outside the machine: not the egress
  allowlist, the approval mode, tools, model routes, mounts, CPU or memory,
  nor whether a port is public. Keys for those do not exist, so a recipe that
  tries is refused by `deny_unknown_fields`, not silently ignored.
- A recipe from a branch or fork is the same untrusted input as one from the
  default branch.

**2. Databases.** One per agent, inside the agent's machine, copied by cloning
a seeded machine. See [agent database clones](../decisions/agent-database-clones.md),
which corrects two points of the review: the database does not live in the
control-plane cluster, and the record of a drop is the existing audit chain,
not `ledger_column_guard.py`, which is a migration lint.

**3. Value injection.** A flat key-to-value table computed once by Hearth when
the machine starts, then one substitution pass over `[env]`:

- The keys are fixed by the recipe's own declarations:
  `services.<name>.url`, `services.<name>.port`, `accessories.<name>.url`.
  A value comes from that table, never from another `[env]` entry, so a
  cycle cannot be written.
- An unknown key is an error at load, not an empty string. There is no shell
  evaluation and no escape syntax beyond `$${` for a literal `${`.
- **`services.<name>.url` is `http://127.0.0.1:<port>`**, the address that
  works inside the machine where the services and the agent run. The review
  suggested resolving it from the `expose_port` preview plumbing
  (`migrations/0078_machine_previews.sql`). A preview URL is a different
  value: it belongs to a person, carries a token, and expires
  (`expires_at`). Injected into an environment at boot, it would go stale and
  leak a person's preview link into processes. Previews stay what they are:
  a person asks, `expose_port` opens one, the console shows it.

**4. `hearth init`.** A skill: the agent reads the repository and drafts
`.hearth.toml`. A person approves it before it is committed or used, the
same way any change the agent proposes is approved. Because of part 1, the
approval is about whether the setup is right, not about whether it is safe.
Safety does not depend on the person reading the file.

## Slices, when scheduled

| PR | Scope | Main files |
|---|---|---|
| 1 | Parse and validate `.hearth.toml`; the resolver; unit tests (unknown key, unknown field, `$${`, no recursion) | new module in `crates/hearth-control` |
| 2 | Seed machines: run `setup.steps`, stop Postgres cleanly, flush, snapshot; record the seed on the machine | `crates/hearth-control/src/service.rs`, `crates/hearth-host` (snapshot path already exists) |
| 3 | Agent machines cloned from a seed; `[env]` and services written into the guest at start | control plane plus guest session |
| 4 | `hearth init` skill and its approval path | `skills/`, approvals |

Red proofs to write with them: `recipe-unknown-key-errors`,
`recipe-cannot-set-egress`, `recipe-env-no-recursion`, and
`seed-snapshot-after-clean-stop` (a seed snapshotted with Postgres still
running is refused).

## Open questions for the owner

- Where `.hearth.toml` sits in the slice order.
- Whether `[accessories]` starts with Postgres only. Recommended: yes.
- Whether a seed is per repository or per repository and commit. Recommended:
  per repository, refreshed on demand, with the commit recorded.
