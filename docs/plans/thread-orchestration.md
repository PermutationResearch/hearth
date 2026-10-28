# Thread orchestration: one conversation that delegates across models and machines — plan

**Status:** O-D1 to O-D5 approved by the owner as recommended (2026-10-28:
"Approve, build phase 1"). Phase 1 built 2026-10-28
([as built](#as-built-phase-1-2026-10-28)); phases 2–5 are not.

**Why.** The owner pasted a description of T3 Code's Orchestrator V2 and
"linked environments" (2026-10-28) and asked for it for Hearth. In that
description one visible thread spans providers, models, harnesses and
machines:

- a person switches provider or model between turns, and the thread keeps its
  identity;
- an agent calls `delegate_task` to start a child thread on another
  provider, model or machine, and is woken when the child finishes;
- a lineage view shows forks, handoffs, spawns and merge-backs;
- outside agents drive threads through one MCP server;
- separate T3 servers pair with each other, and a parent on one machine
  follows a child on another.

That description is a pasted summary, not source. Hearth's last study of T3
Code (`pingdotgg/t3code` at `13aa882`, [console C2](console-c2-chat.md))
predates Orchestrator V2. Read the V2 source for `delegate_task`'s wake and
batching semantics before building phase 1.

## What Hearth already has

Hearth starts from the opposite topology. In T3 one server is one machine,
and machines link to each other. In Hearth one control plane owns many hosts
and machines, several control-plane instances share one PostgreSQL
([hearth-cloud](hearth-cloud.md)), and the journal there is the only thread
history. Most of what T3 adds by linking servers is, in Hearth, a question
of authorization inside one database.

| T3 concept | Hearth today | Gap |
|---|---|---|
| AppThread: one conversation | A thread, with an immutable provider binding and model route (migration 18) | No projection groups a successor chain and its subagents as one conversation |
| Runs, provider threads | Runs under a run lease; native sessions (`threads/sessions.rs`, `native_runtime`) | None for this plan |
| Mid-thread provider/model switch | Successor threads (`threads/successors.rs`): a person asks between turns; memory is copied and checked against the journal; budget is shared; the switch is reversible | No queued switch; no remembered per-provider settings |
| `delegate_task` to any provider/model | `spawn_agent` (`threads/agents.rs`): a full thread for the same person, with the parent's mode, model and budget, optionally in its own worktree; at most 4 running, 2 deep | Same machine and same model only (`provider_binding: None`) |
| Parent wakes when children finish, results batched | Fleets do this: `threads/fleet_wakeup.rs` turns a finished batch into a durable system input under the normal run lease, and recovery covers a crash in between | Subagents do not: `spawn_agent` with `wait` and `agent_result` block inside a tool call for at most 600 s |
| Cannot escalate past the parent | Already true: same person, same mode, shared budget, `CreateThread` checked | None |
| Merge-back | Fleet proposals go through serial verification and publication ([heartbox](heartbox.md)) | Subagent branches are merged by hand; [checkpoints-and-merge-back](checkpoints-and-merge-back.md) is proposed, not built |
| Fork | — | Not proposed here |
| MCP toolkit to drive threads | `hearth heartbox mcp` (worker lifecycle only); the `hearth` CLI; AHP | No MCP server for threads |
| Linked environments across machines | One control plane over many hosts; placement and quotas (`placement.rs`) | A thread cannot start a child on another machine |
| Pairing separate servers | — | Not proposed here (O-D5) |
| Cross-harness children (Claude Code, Codex) | Provider registry with built-in, Codex and Claude bindings | Native providers are disabled until their gates close ([architecture](../ARCHITECTURE.md#evidence-labels)) |

## Decisions for the owner

- **O-D1. May an agent choose its child's model?** Today "a model never
  chooses its successor": only a person switches. Recommended: a subagent
  may name a model only from a list the team's admins publish, and the
  default stays the parent's model. A successor stays a person's decision.
  The child is a new thread, so the parent's binding never changes.
- **O-D2. May an agent start a child on another machine?** Recommended: yes,
  within the same team, only where the thread's starter holds a role that
  allows `CreateThread` on the target machine, checked at spawn and again at
  every call the child makes (as `paused_access` does today). A team admin
  role confers nothing here, as elsewhere.
- **O-D3. Is the conversation a new record or a projection?** Recommended: a
  projection. The root is the first predecessor; the conversation is that
  root, its successor chain and every descendant by `parent_thread_id`,
  folded from the journal. No new table owns state, so no second history can
  drift from the journal.
- **O-D4. Should outside agents drive threads through MCP?** Recommended:
  yes, as a thin `hearth mcp` server over the authenticated API with the
  person's own CLI credentials, like `heartbox mcp`. It offers no approve
  tool: approvals stay in Hearth, and an MCP host's prompt is not a decision.
- **O-D5. Pair separate Hearth deployments?** Recommended: not now. A child
  journal in another deployment's database breaks "PostgreSQL owns thread
  state" unless the parent treats the remote result as evidence only. That
  design belongs with [hearth-cloud](hearth-cloud.md), and one deployment
  already spans many hosts.

## Phases

Each phase is a slice of its own. Every new guard gets a replay under
`tests/mutations/`.

### Phase 1: children wake their parent

Generalize the fleet wake to subagents.

- When a parent is idle and every child it is waiting on has ended its turn
  (finished, failed, stopped or waiting for a person), one durable system
  input carries all their reports, claimed under the normal run lease.
  Recovery scans cover a crash between the commit and the run.
- `spawn_agent` takes `wake`: the call returns at once and the parent is
  woken later. The parent stays `idle` meanwhile (see as built).
- `spawn_agent` takes a `request_id`, unique per parent. A call cut off by a
  restart and issued again returns the existing child instead of starting a
  second one.

Red proofs: removing the all-children check wakes a parent early; removing
the uniqueness on `request_id` starts two children; removing the recovery
scan loses a wake after an injected crash.

#### As built (phase 1, 2026-10-28)

- **Migration 70**, `subagent_spawns`: one row per child, written in the
  transaction that creates it, with the parent's `request_id`
  (`UNIQUE (parent_thread_id, request_id)`), `wake`, and `reported_seq`, the
  parent's `agents.ready` event that carried the child's report. A trigger
  keeps the row as it was started, sets `reported_seq` at most once, and
  refuses deletes.
- **`spawn_agent`** takes `wake` (a boolean, refused together with `wait`)
  and `request_id` (1 to 200 characters). A `request_id` the parent already
  used returns the first child's report before any worktree is made; an
  insert that loses a race to another instance does the same through the
  unique constraint.
- **`threads/agent_wakeup.rs`.** When any run ends, Hearth tries to wake the
  thread's parent and then the thread itself. A parent is woken only while it
  is `idle` after a completed turn, on the built-in provider, and only when
  none of its unreported waking children is `running`. The reports go into
  one `agents.ready` event under the parent's lock, together with the
  children's `reported_seq` and the parent's run claim. The recovery scan
  makes the same try for every such parent.
- **`agents.ready`** is a run input like `fleet.ready`. The SQL that finds a
  turn's input now reads `RUN_INPUTS` instead of a list written into each
  query. AHP shows it as a `systemNotification`, and the console as a note.
- **Changed from the plan.** There is no `waiting_children` state: the
  parent stays `idle`, so a person can still message it, and no existing
  state check changes. `wait: "wake"` became a separate `wake` flag, so
  `wait` keeps its boolean schema. A parent whose last turn did not complete
  (a person stopped it, or it failed) is not woken; its children are
  reported after its next completed turn.

### Phase 2: children on another model (O-D1)

- Migration: `team_delegation_models (team, model_route, added_by, added_at)`,
  changed only by team admins and audited.
- `spawn_agent` takes `model`. It is refused unless the route is on the
  team's list and in the gateway's configured routes. The child's
  `thread.created` records the model and that the parent chose it.
- The provider stays `builtin` in this phase. The child shares the parent's
  budget, as now.

Red proofs: an unlisted model starts a child; a non-admin changes the list;
the child's usage escapes the parent's budget.

### Phase 3: children on another machine (O-D2)

- `spawn_agent` takes `machine` (id or name) and an optional `workdir`.
- Without `workdir`, Hearth resolves the parent's repository on the target
  machine by its canonical remote URL, inside the starter's own account
  there, and refuses if there is none or more than one. With `worktree`, the
  worktree is made on the target.
- The child holds its own activity lease on the target machine. The parent's
  lease on its own machine is unchanged.
- The `spawn_agent` call's journaled result names the target machine; the
  child's `thread.created` names its parent thread and machine.

Red proofs: a starter without a role on the target starts a child there; a
child keeps acting after the starter's role on the target is revoked; an
ambiguous repository match picks one; the target machine stops while the
child holds its lease.

### Phase 4: the conversation view (O-D3)

- One projection, served over AHP and the console's API: the root thread,
  its successor chain, the subagent tree, and fleet items, each with model,
  machine, state, tokens and last answer.
- The console shows it as a lineage panel beside the thread view, and the
  thread list collapses a conversation into one row.
- Only threads the viewer may see appear; a hidden child shows as a count.

Red proofs: a child on a machine the viewer cannot see appears; a successor
drops out of its chain.

### Phase 5: `hearth mcp` (O-D4)

- Tools: list, show, create, message, wait, read, search and stop threads,
  each one authenticated API call as the person whose CLI credentials it
  uses.
- No approve tool, and no tool that changes approval rules, teammates or
  grants.
- Only tool definitions are sent; the server sends no instructions,
  prompts or resources.

Red proofs: a tool performs an effect without an API call; an approve tool
appears in `tools/list`.

### Blocked: children on Claude Code or Codex

A child on a native provider waits for native provider enablement. Once
enabled, `spawn_agent` takes `provider` from the same admin list as O-D1.
Handover across providers is lossy: the child gets its task and the
parent's notes, not the parent's tool history. This plan does not change the
native gates.

## Not proposed

- Pairing separate deployments (O-D5), and a tunnel product like T3
  Connect: the tailnet already reaches the live instance.
- Placing new threads across machines automatically. Placement chooses
  hosts for new machines; choosing a machine for a thread is a person's or
  an agent's explicit choice under O-D2.
- Fork, queued switches and remembered per-provider settings. Each is
  small, and none is needed for delegation.
- Native desktop and mobile apps.
