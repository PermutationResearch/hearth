# Hearth architecture contract

Status: canonical target architecture and acceptance requirements, agreed 2026-10-19. Component implementation and recorded verification are distinguished below. A box in a diagram establishes no security, durability, recovery or reliability guarantee.

This contract governs the ownership and trust boundaries in the [original design](DESIGN.md), [provider integration plan](plans/provider-registry-acp.md) and their acceptance work. Historical evidence retains its original platform and candidate scope. This document changes requirements, not runtime behavior or deployment authorization.

The [complete implementation and remaining-work checklist](plans/implementation-completion.md) consolidates existing capabilities, unfinished integrations, qualification gaps and delivery dependencies. It does not change this contract.

## Non-negotiable requirements

**Authority.** PostgreSQL owns thread state, permissions, approvals and the authoritative execution journal. Hearth authorizes execution, records outcomes and applies configured verification. Guest messages, native session files, tool exit reports and signed cleanup receipts are evidence for control-plane decisions; none independently commits a successful tool call or completes a task. Client projections derive authoritative state from the PostgreSQL journal. Uncommitted streaming output must be distinguishable from durable outcomes.

**Durability.** ZFS persists machine disks, workspaces and qualified pi-durable/provider state. The control plane records durable references, identity, integrity information, journal watermarks and execution outcomes. A filesystem snapshot is not an execution commit. PostgreSQL and ZFS do not share an atomic transaction: checkpoint publication and restoration must explicitly reconcile both stores. Unknown or interrupted operations remain uncertain until reconciled; recovery must not blindly replay them.

**Isolation.** Every managed agent thread, adapter, tool process and filesystem callback executes under its initiating person's Unix identity in the selected guest/workspace, including on shared team machines. Team membership grants authorization; it does not create a shared team UID. No ambient root, sudo grant, inherited credential or privileged control socket may confer authority on an agent. Trusted host/guest helpers may perform fixed privileged lifecycle/admission/cleanup operations, while agent/vendor code remains under the initiating person's UID. These requirements do not establish hostile same-guest tenant isolation merely from separate UIDs.

## Target components and boundaries

Every component in this diagram is a target role. Use the evidence labels below to determine its qualification.

```mermaid
flowchart TB
    clients["Browser / CLI / IDE / agents"]
    control["Hearth control plane: identity, authorization, threads, policy, verification"]
    registry["Typed provider registry: built-in / Codex / Claude; immutable bindings"]
    builtin["Built-in agent reasoning: control plane"]
    pg[("PostgreSQL: authoritative journal, permissions, approvals, OptChat, ledger, durable references")]
    leases["Activity leases: run, machine and cleanup ownership"]
    gateway["Keyless gateway: scoped grants, attribution, limits, reserve/settle"]
    external["Authorized upstream models / integrations"]
    subgraph host["Physical NixOS host with KVM"]
        supervisor["Hearth Host Supervisor: lifecycle, networking, quotas, reconciliation"]
        zfs[("ZFS: persistent guest disks, snapshots, qualified durable state")]
        subgraph vm["Firecracker guest: separate accounts for each person"]
            admission["Trusted guest admission / supervision boundary"]
            adapter["Hearth-owned ACP adapter: initiating person's UID"]
            native["Codex App Server / Claude Agent SDK: person UID"]
            tools["Scoped guest tools and callbacks: person UID"]
            workspace["Person's workspace and qualified pi-durable / provider state"]
        end
    end
    backup["Independent backups: PostgreSQL recovery plus off-host ZFS copies"]
    clients <-->|"HTTPS / AHP over WebSocket; SSH access uses person/machine certificates"| control
    registry --- control
    control --- builtin
    control <--> pg
    control --- leases
    control <--> gateway
    gateway <-->|"Credentials stay at the gateway; narrowly scoped upstream access"| external
    control <-->|"Authenticated host control protocol"| supervisor
    supervisor -->|"KVM / Firecracker lifecycle"| vm
    supervisor -->|"Volume lifecycle"| zfs
    control <-->|"Authenticated machine-bound vsock channel; bounded ACP/session framing"| admission
    admission <-->|"ACP; no additional execution authority"| adapter
    builtin <-->|"Authorized tool requests over the authenticated machine channel"| admission
    admission -->|"Person-bound execution"| tools
    adapter <-->|"Pinned official vendor interface"| native
    tools --> workspace
    native -->|"Initiating person's UID"| workspace
    zfs <-->|"Guest block device; filesystem data"| workspace
    admission <-->|"Per-run, expiring model grant; authenticated ingress"| gateway
    pg --> backup
    zfs --> backup
```

The provider registry belongs to Hearth. Provider selection and artifact/policy bindings cannot be changed by a repository, prompt or guest. External ACP adapters translate official vendor interfaces; they do not own machine identity, permission policy or canonical thread history. The built-in agent keeps its control-plane reasoning path; its guest tools obey the same person-bound execution rules. The diagram does not move that reasoning loop into a guest.

AHP is the client/control-plane protocol. ACP is the internal adapter protocol. Vsock is the host/guest transport boundary, not an identity or authorization decision by itself. Bind ingress and session authority to the actual machine, person, thread, run and epoch. SSH certificates remain a separate person/machine access mechanism. Existing fixed-SSH-relay experiments provide interim transport evidence, not vsock qualification.

Private networking connects clients, control plane and hosts; it does not replace application authorization. A shared machine has several person accounts rather than a team account. Browser/CLI views consume Hearth's authorized journal projections, never unauthenticated guest declarations of progress or success.

## Storage and recovery contract

| PostgreSQL / OptChat | ZFS / pi-durable and guest state |
|---|---|
| Authoritative thread/run state, ordered execution journal, permissions and approvals | Persistent guest disks, person workspaces and files |
| OptChat log, summary tree and materialized context view | Qualified pi-durable/provider runtime state and checkpoint bytes |
| Durable artifact/snapshot references, integrity metadata and publication watermarks | Referenced snapshots, checkpoint files and restored disk contents |
| Recorded execution outcomes, uncertainty, verification and accounting | Observable execution effects and supporting recovery evidence |

The pi-durable label describes the required guest durability role. It does not establish that a particular service has been ported, that native checkpoint resume works, or that its files can replace the PostgreSQL journal.

For a cross-store checkpoint, retain a stable checkpoint/operation identity and its machine, person, thread/run, epoch, journal watermark and storage identity. Publish only after the referenced storage state is durably available and its integrity/ownership has been checked. Reconcile interrupted publication and orphaned references explicitly. Restore PostgreSQL and ZFS into an isolated environment, match their watermarks and identities, and fence stale runners before accepting work. A guest disk restored behind the journal must not cause an old permission or uncertain effect to execute again.

A native provider's completion signal is an observed event. Hearth persists an authorized execution outcome and applies its own completion/verification policy. Cleanup proof establishes its stated process/resource properties; it does not prove the requested application effect succeeded. Evidence gaps remain visible as unknown, interrupted or uncertain.

## Activity leases and credential boundaries

A guest-resident agent holds a machine activity lease while its process, tools, model waits or required cleanup remain active. Pending approval does not permit idle shutdown while that process is still admitted. Release the activity lease only after proven shutdown/join or a qualified checkpoint-and-stop. A control-plane-only built-in model wait may release guest activity after all guest work is joined. Expiry fences new effects and triggers supervised cleanup; uncertain cleanup cannot silently become a successful stop.

Provider credentials remain in the gateway's protected credential store. Guests receive expiring grants bound to the admitted person/machine/thread/run and permitted routes. BYOK changes who supplies upstream credentials, not where they may be exposed. Gateway authorization, attribution and reserve/settle limits remain control-plane decisions; adapter-reported usage does not independently charge the ledger or expand a budget.

## Where each guarantee is enforced

A diagram shows where data flows; it proves nothing. This map names, for each
guarantee the control plane and host keep, the code that enforces it and the
**red proof** that shows a test fails without it: a deliberate defect that a
named test must catch. Mapped on 2026-10-21 at `ef67c5e`.

There are two kinds of red proof:

- **Replays** under [`tests/mutations/`](../tests/mutations/README.md) are committed patches.
  `scripts/regression-mutation-check.sh` applies each one, runs its test and
  restores the file. The tests that need a VM run in fcnest.
- **Recorded** proofs are a dated `mutants.py` with its results in an evidence
  directory. They show the test caught the defect on that date, against that
  code. A later change can remove the text a mutant edits, so rerunning one is
  a check of its own.
- **README only** marks proofs described in an evidence README without a
  runnable list.

| Guarantee | Enforced in | Red proof | Not covered |
|---|---|---|---|
| Every action is decided by one policy, and a thread acts as the person who started it. | [`authz::authorize`](../crates/hearth-control/src/authz.rs); `Threads::authorized` and `MachineAccess` in [`threads/mod.rs`](../crates/hearth-control/src/threads/mod.rs) | Replay [authz-owner-actions-need-owner](../tests/mutations/authz-owner-actions-need-owner/) (`authz_table::every_subject_against_every_action`). Recorded: [image-templates](verification/image-templates-2026-10-21/README.md), [redaction-rules](verification/redaction-rules-2026-10-21/README.md) `any-user-manages-profiles`, [thread-successors](verification/thread-successors-2026-10-20/README.md) `switch-authorized-as-view`. | The table test covers the decision. A route's call into it is covered only where a test drives that route. |
| A thread's search finds only what its starter may view, in its own team. | `viewable_machines` and the query in [`threads/search.rs`](../crates/hearth-control/src/threads/search.rs) (each machine decided by `authz::authorize` with `ViewThread`); the index in [migration 38](../crates/hearth-control/migrations/0038_thread_search.sql) | Recorded: [thread-search](verification/thread-search-2026-10-21/README.md). | Excerpts quote other threads into the searching thread's own journal and memory. |
| A call cut short by a restart never runs again unless it only reads; such a call runs again at most twice. | [`tools::interrupted`, `Spec::replay_on_restart`](../crates/hearth-control/src/tools.rs); recovery in [`threads/calls.rs`](../crates/hearth-control/src/threads/calls.rs) | Recorded: [tool-replay](verification/tool-replay-2026-10-21/README.md), 10 red. Replay [uncertain-call-never-rerun](../tests/mutations/uncertain-call-never-rerun/) (`thread_tools::a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again`). | One intermittent failure of `a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again` (once in about 14 runs) is unexplained. |
| A model-call ledger row is finished once and never changed after. | Trigger `model_calls_finish_once` ([migration 6](../crates/hearth-control/migrations/0006_threads.sql)); [`ledger.rs`](../crates/hearth-control/src/ledger.rs) | Replay [model-calls-finish-once](../tests/mutations/model-calls-finish-once/) (`threads::the_journal_and_the_ledger_cannot_be_rewritten`). Recorded: [background-compaction](verification/background-compaction-2026-10-20/README.md). | |
| The journal is append-only, and each event links to the one before. A changed payload, link or audit row is found. | `threads_append_only` (migrations [6](../crates/hearth-control/migrations/0006_threads.sql), [34](../crates/hearth-control/migrations/0034_redactable_journal.sql)); the chain trigger ([migration 27](../crates/hearth-control/migrations/0027_integrity_chain.sql)); [`integrity::verify`](../crates/hearth-control/src/integrity.rs) | Recorded: [journal-redaction](verification/journal-redaction-2026-10-21/README.md), the verifier's 4 mutants. README only: [integrity-and-roles](verification/integrity-and-roles-2026-10-20/README.md) (hash check, anchor, checkpoint, head lock). | No replay. The table owner can switch a trigger off: the verifier and the off-host anchors detect that, but nothing prevents it. |
| The serving role cannot change or delete history, nor write a record only the owner's functions write. | [`db::apply_runtime_grants`](../crates/hearth-control/src/db.rs) | Recorded: journal-redaction `runtime-may-write-records`; redaction-rules `serving-writes-rule-sets`. README only: integrity-and-roles (revoke dropped). Test: [`runtime_role.rs`](../crates/hearth-control/tests/runtime_role.rs). | Holds only with a separate serving role ([database roles](operations/database-roles.md)); a deployment that serves as the owner has no such split. |
| Only a recorded redaction changes stored text, and only a published, unchanged profile chooses what is redacted. Memory stays what the journal implies. | `redact_thread_event` ([migration 34](../crates/hearth-control/migrations/0034_redactable_journal.sql)); `redact_stored` and the guards' `redaction_permits` ([migration 37](../crates/hearth-control/migrations/0037_redaction_stores.sql)); [`redaction::profiles`](../crates/hearth-control/src/redaction/profiles.rs) and [migration 36](../crates/hearth-control/migrations/0036_redaction_rules.sql); [`threads/redaction.rs`](../crates/hearth-control/src/threads/redaction.rs) | Recorded: journal-redaction (11 red), redaction-rules (13 red), [redaction-scan](verification/redaction-scan-2026-10-21/README.md) (17 red). | Runs, shards and workers are [plan](plans/historical-redaction.md) slice 4. `audit_events` is not redacted. |
| A thread keeps the curated notes it started with, and a note added later reaches only the next thread. One person's notes reach only threads they start. The caps are the database's. An agent only proposes a note: it reaches no prompt until the people who may write those notes accept it. | [`notes.rs`](../crates/hearth-control/src/notes.rs); `insert_thread` and `Thread::system` in [`threads/mod.rs`](../crates/hearth-control/src/threads/mod.rs); [`threads/note_tool.rs`](../crates/hearth-control/src/threads/note_tool.rs); migrations [41](../crates/hearth-control/migrations/0041_notes.sql) and [44](../crates/hearth-control/migrations/0044_note_proposals.sql) | Recorded: [notes](verification/notes-2026-10-21/README.md) (13 red), [note-proposals](verification/note-proposals-2026-10-21/README.md) (14 red). | No eval gate checks a team note yet (phase 3). |
| A skill reaches a thread only once a team admin publishes it on a passing `improve` eval run for that very version. A thread keeps the index it started with, and its `skill` tool returns the version that index named. An eval arm that loads a skill gets the shipped tool's output and is graded on its next reply. | Migration [46](../crates/hearth-control/migrations/0046_skills.sql) (`skills_rules`, the redaction retirement, one published version per name); [`skills.rs`](../crates/hearth-control/src/skills.rs); `Threads::skill_check`, `loaded_skill` and `after_load` in [`threads/evals.rs`](../crates/hearth-control/src/threads/evals.rs); `Threads::specs_for` | Replays `skills-*`, `eval-loads-*`, `eval-estimate-counts-*` and `eval-follow-up-uses-the-skill-tool` (see [tests/mutations](../tests/mutations/README.md)); tests `skills.rs`. | The review that drafts skills (phase 3) and import and export (phase 4) are not built. A suite's noise floor comes from one-call arms, so a skill's verdict near the floor leans optimistic. |
| A loop ends only when its exit check passes, a cap or the budget is reached, it stalls, or a person stops it. Never because the model says it is done. Each iteration starts with no memory, and none starts twice. | [`threads/loops.rs`](../crates/hearth-control/src/threads/loops.rs); [migration 42](../crates/hearth-control/migrations/0042_loops.sql) (the moves, the unique iteration index, the fixed loop columns) | Recorded: [loops](verification/loops-2026-10-21/README.md) (15 red). | No console section yet, and no loop has run on a real model. |
| Memory is made from the journal, and compaction keeps the original events: a summary records what it was made from. | [`threads/memory_check.rs`](../crates/hearth-control/src/threads/memory_check.rs) (`rebuild_entries`, the check, restore); [`memory::node_digest`](../crates/hearth-control/src/memory.rs) | Recorded: [optchat-journal](verification/optchat-journal-2026-10-20/README.md), thread-successors, [thread-properties](verification/thread-properties-2026-10-21/README.md). | optchat-journal `restore-without-prefix-check` is stale: the text it edits has changed. |
| A thread that spent its budget makes no model call until the budget is raised; a successor shares its predecessor's budget. | `budget_refuses` in [`threads/run.rs`](../crates/hearth-control/src/threads/run.rs) | Recorded: thread-properties (`budget-*`), [model-call-rules](verification/model-call-rules-2026-10-20/README.md). Replay [thread-budget-stops](../tests/mutations/thread-budget-stops/) (`threads::a_thread_stops_at_its_token_budget_until_it_is_raised`). | |
| Provider credentials stay at the gateway. A guest gets an expiring grant bound to its person, machine, thread and run. | [`gateway_grants.rs`](../crates/hearth-control/src/gateway_grants.rs) (`mint`, `verify`, `revoke`); the gateway proxy and accounting | Replays [gateway-grant-revocation-holds](../tests/mutations/gateway-grant-revocation-holds/) and [gateway-grant-expiry-after-lock](../tests/mutations/gateway-grant-expiry-after-lock/) (`gateway_grants`). The gateway's tests build only with `--features synthetic-provider`: a plain `cargo test` compiles them out and runs none. | Removing the grant's own machine-claim check alone fails no test: the session binding and the scope match refuse the wrong ingress too, so that check is a third layer with no test of its own (found 2026-10-22). The proxy and accounting have tests and no red proof. |
| SSH access is a certificate for one person on one machine, and each one is audited. | [`sshca.rs`](../crates/hearth-control/src/sshca.rs); host accounts in [`host/accounts.rs`](../crates/hearth-host/src/host/accounts.rs) | README only: [ssh-keys](verification/ssh-keys-2026-10-20/README.md) (key logins limited to root's own file), [terminal-and-app](verification/terminal-and-app-2026-10-20/README.md) (certificate marker), [audit-atomicity](verification/audit-atomicity-2026-10-20/README.md) (certificate before its audit). Test: `ssh_certs.rs`. | No replay and no runnable list. |
| Being a team admin or owner is no role on a machine. An admin sees the team's machines and may grant roles on them, themselves included, and each grant is audited; anything inside a machine needs a grant. | `machine_at_least`, `ViewMachine` and `Share` in [`authz::authorize`](../crates/hearth-control/src/authz.rs); `Control::my_roles` and `Control::admin_teams` in [`service.rs`](../crates/hearth-control/src/service.rs); `can_share` in the console's [`MachineDetail.tsx`](../web/console/src/pages/MachineDetail.tsx) | Replays [admins-hold-no-machine-role](../tests/mutations/admins-hold-no-machine-role/) (`authz_table::every_subject_against_every_action`), [my-roles-report-only-grants](../tests/mutations/my-roles-report-only-grants/) and [team-admins-may-share](../tests/mutations/team-admins-may-share/) (`service::team_admins_see_every_machine_but_act_only_on_a_grant_they_are_given`), [console-share-follows-can-share](../tests/mutations/console-share-follows-can-share/) (Vitest). | A thread an admin started on a machine they hold no grant on stops as `paused_access` when it next acts on the machine. |
| Agent code cannot gain privileges: every agent call runs under `no_new_privs`, which its certificate forces, so a person's sudo grant never reaches their agent. | `AGENT_FORCE_COMMAND` in [`sshca.rs`](../crates/hearth-control/src/sshca.rs); `Control::issue_agent_certificate` in [`service.rs`](../crates/hearth-control/src/service.rs) | Replays [agent-certs-force-no-new-privs](../tests/mutations/agent-certs-force-no-new-privs/) (`ssh_certs::an_agent_certificate_forces_no_new_privs_and_a_persons_does_not`), [agent-calls-cannot-gain-privileges](../tests/mutations/agent-calls-cannot-gain-privileges/) (`thread_tools::agent_calls_run_unable_to_gain_privileges`, through real sshd). | Proven against the test sshd on the build VM, not on a real guest with a sudo grant (the physical-host gate below). Membership in a root-equivalent group such as `docker`, `lxd` or `disk` would bypass it; Hearth adds no one to those groups. |
| Work runs under its person's own account, and writes made for an identity never follow a symlink. | Host accounts; `real_dir` in [`host.rs`](../crates/hearth-host/src/host.rs) | Replay [identity-writes-never-follow-symlinks](../tests/mutations/identity-writes-never-follow-symlinks/) (`identity_replaces_guest_symlink_directories_without_following_them`). README only: [guest-filesystem](verification/guest-filesystem-2026-10-18/README.md), [file-edits](verification/file-edits-2026-10-20/README.md). | Separate accounts per person on a real guest are not production-verified (the physical-host gate below). |
| A machine is not stopped while admitted work holds it. | Activity leases in [`service.rs`](../crates/hearth-control/src/service.rs) (`machine_activity_leases`) | Replays [activity-lease-holds-the-machine](../tests/mutations/activity-lease-holds-the-machine/) and [activity-lease-lapses](../tests/mutations/activity-lease-lapses/) (`multi_instance::a_tunnel_open_on_one_instance_keeps_every_sweep_away`). README only: run-lease mutants in [placement-and-multi-instance](verification/placement-and-multi-instance-2026-10-20/README.md). | |
| The host relays a guest connection only to the guest's SSH port, over the vsock path it names. | [`vsock.rs`](../crates/hearth-host/src/vsock.rs) | Recorded: [vsock-long-names](verification/vsock-long-names-2026-10-21/README.md). README only: [nixos-durable-vsock](verification/nixos-durable-vsock-2026-10-20/README.md) (port, handshake). | Booting with the vsock device under the jailer is not yet proven. |
| A commit cannot add a column to a guarded table, register a migration wrongly, or widen the secret-scan allowlist unnoticed. | [`ledger_column_guard.py`](../scripts/ledger_column_guard.py), [`migration_number_guard.py`](../scripts/migration_number_guard.py), [`.gitleaks.toml`](../.gitleaks.toml) | Replays [ledger-guard-refuses-new-columns](../tests/mutations/ledger-guard-refuses-new-columns/), [migration-guard-refuses-unlisted-files](../tests/mutations/migration-guard-refuses-unlisted-files/), [gitleaks-test-key-allowlist-stays-narrow](../tests/mutations/gitleaks-test-key-allowlist-stays-narrow/). | They run only where the hooks are installed: Hearth installs none automatically. |

**Known stale proofs** (as of `fc2631f`):

- **Replays.** Eighty-three are committed. Two had stopped applying after
  `b04988b` and `7044d9e` and were remade on 2026-10-21
  ([evidence](verification/regression-replays-2026-10-21/README.md)).
  On 2026-10-22, ten were added (explicit machine grants, agent
  `no_new_privs`, the gateway grants and the activity lease), and
  `authz-owner-actions-need-owner` was remade after Share stopped being
  owner-only. Those eleven were run that day, and all were caught. Ten
  more for skills were added the same day and all were caught. One,
  `skills-publishing-retires-the-one-before`, first reported BROKEN
  because its expected text was wrong; it was corrected and rerun.
  After the Codex session's review of load-then-grade, two were added
  for the run estimate and `eval-estimate-counts-the-follow-up` was
  remade on the new code.
  Later that day the tracing and machine-reach commits added fifteen
  (see their commit messages), and three were added for the ask-mode
  default; those three were run and caught.
  Eight more came with tasks phase 1 (people's tasks, start on a task, the
  team list, and the sidebar following machine roles); all were run and
  caught.
  Five came with tasks phase 2 (the console's board, graph and close, and
  the history naming people); all were run and caught.
  Three came with phase 3 (the team Tasks page); all were run and caught,
  after two checks were fixed: one title held an apostrophe that broke its
  quoting, and one assertion had no message to match.
  Three came with phase 4 (the `hearth task` CLI); all were run and caught.
  The synthetic-provider and query-cache commits added thirteen more (see
  their commit messages). Phase 5 added one, run and caught; and
  `console-board-column-from-state` and `console-close-needs-note`, which
  had stopped applying once phase 3 moved their code to `TaskViews.tsx`,
  were remade there, run and caught. The sidebar icon fix added
  `console-sidebar-icons-distinct`, run and caught. The fix that keeps a
  NUL in a command's output out of the journal added
  `tool-result-nul-kept-out`, run and caught.
- **Recorded mutants whose text is gone.** Four of the 168 recorded mutants
  edit text that no longer exists, so they would stop at their own check if
  rerun: drift-check `check-skipped`, edit-hashes `change-not-journaled`,
  image-templates `template-of-any-team` and optchat-journal
  `restore-without-prefix-check`. What they recorded holds only for the code
  of their date.

**Gaps:** the gateway proxy and accounting have no red proof. Apart from
the replay `agent-certs-force-no-new-privs`, SSH certificate scoping has only
README-described proofs, which cannot be rerun.

## Evidence labels

Track implementation and verification separately for each capability:

| Label | Meaning |
|---|---|
| Planned | Required behavior without sufficient implementation evidence. |
| Prototype | An isolated or partial integration/fixture demonstrates a bounded path. |
| Implemented | Production-path source exists with linked component evidence; complete deployment acceptance may remain open. |
| Production-verified | The exact candidate passed the required real-stack security, persistence, recovery and reliability gates on the named physical host/OS/architecture, with retained artifacts, failures and cleanup evidence. This label alone does not authorize release. |

A capability may be implemented while its integration remains prototype or unverified. Every verification claim names its candidate/artifact, platform, test, result, limits and evidence location. An ignored, skipped, zero-test, aborted or unexecuted check is not a pass. A source change or different platform requires an explicit evidence-applicability review. Production diagrams must label unresolved paths accordingly; target diagrams must be labeled as target designs.

Current recorded position, not a new runtime verification:

| Capability | Implementation / integration position | Production qualification |
|---|---|---|
| Host machine lifecycle and ZFS disks | Implemented host code; development/fixture evidence | Physical NixOS/KVM/Firecracker/ZFS foundation below remains open. |
| PostgreSQL thread journal, permissions, approvals and OptChat | Implemented components and recorded functional evidence | Cross-store crash/restore and complete released-stack qualification remain open. |
| Provider registry, native adapters and guest supervision | Implemented source; prototype full-stack integration | Native providers disabled; latest unconditioned composition failed root admission. |
| Gateway attribution, grants and accounting | Implemented components with recorded tests | Actual native guest composition, limits and recovery still require complete proof. |
| Machine-bound vsock production path and pi-durable cross-store integration | Target integration remains unqualified | Ubuntu/SSH or provider checkpoint fixtures cannot satisfy these gates. |
| Activity leases, crash recovery, audit and backup restoration | Required guarantees with partial component evidence | Whole-stack failure, restore and resource tests remain open. |

Evidence: [provider plan](plans/provider-registry-acp.md), [recorded component checks](experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/README.md), and [latest guest failures, aborted attempt and cleanup](experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/guest-composition/README.md). Those records do not establish production verification on a physical NixOS host.

The [OptChat journal spike](verification/optchat-durability-2026-10-19/README.md)
adds bounded Linux/PostgreSQL proof for consistent snapshot reads, concurrent
client admission, raw-history zoom/reload, interrupted summary recovery and
per-summary budget checks. It uses the existing journal and grants no guest,
optimizer or summary independent authority. Actual machine stop/start and whole
process/storage recovery remain unqualified; no new continuous-workspace UI or
production qualification follows from these tests.

## Next milestone: physical infrastructure proof

The next architecture acceptance milestone is one explicitly authorized physical NixOS host with working KVM, Firecracker and persistent ZFS-backed guest disks. No host destination or credentials are inferred from this requirement.

1. Freeze host configuration, hardware/architecture, NixOS/kernel/KVM/Firecracker/ZFS versions, Hearth binaries, image identities and storage topology. Record capacity, device ownership and rollback/recovery procedures before fault injection.
2. Through the real supervisor, create and boot one disposable guest. Write numbered, hashed fixtures; explicitly flush committed fixtures to durable storage and record their expected values. Record the guest UID and disk/machine identity.
3. Stop/start the guest and perform an authorized controlled host reboot. Prove the same disk, committed bytes and correct identity return; retain lifecycle and storage evidence.
4. On that dedicated test infrastructure, inject guest/VMM and host crashes at declared write/lifecycle boundaries. Verify committed data according to the documented flush contract; distinguish uncommitted writes, storage recovery and uncertain operations. Reconcile actual VMM/disk state without duplicate writers, automatic formatting, silent rollback or blind effect replay.
5. Record actual cold/warm boot and stop times, CPU, memory, disk growth and I/O, plus logs, failures and cleanup. These are measured inputs, not hosted-pricing assumptions. Leave production qualification open when any required result is missing.

After that proof, validate the supervisor's full create/stop/start/resize/clone contract, person-bound identity and authorization, AHP/vsock durable execution, the attributed keyless gateway, then complete crash/audit/backup-restoration and resource benchmarks. The detailed [ordered gates](plans/provider-registry-acp.md#required-architecture-validation-order) remain the acceptance sequence. Early physical crash tests establish the storage foundation; they do not close later whole-stack recovery gates.

## Scope and release boundaries

One codebase supports customer-operated OSS and Hearth-operated infrastructure. Hosted pricing, utilization forecasts, subscription allowances, overage rates and margin estimates remain outside this canonical specification until measured Firecracker/ZFS/CPU/memory/I/O results support a separate economic model. No price or utilization assumption is an architecture guarantee.

Commit, push, release and native production enablement remain blocked. Separate Nix build integration remains blocked pending explicitly authorized dedicated-builder access, with no fcnest builder fallback. Existing guest image locks and scoped fixture authorizations are unchanged. This architecture contract authorizes no new host crash, deployment, credential use or infrastructure purchase.
