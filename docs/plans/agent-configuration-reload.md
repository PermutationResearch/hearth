# Versioned agent configuration reload

Owner scope, 2026-10-24: reload tools, skills and prompt fragments when versioned
and journaled; keep the control-plane binary and host supervisor outside this
mechanism. Additional clients use the existing AHP/ACP boundaries and control-plane
authorization. Skills, notes and memories remain units within their existing stores.

## Behavior

`POST /api/v1/threads/{id}/configuration/reload` accepts:

```json
{"message": "Continue with the current accepted notes and published skills.", "tools": ["read_file", "skill", "zoom"]}
```

The response is `201` with the new thread, including its `configuration` metadata.
Use the returned thread ID for subsequent messages or AHP subscriptions. Reload
creates an explicit same-model successor between turns: the running server stays
up, and the predecessor keeps its configuration and can still be resumed.

- Only the initiating person with current machine execution access may reload.
  The agent has no reload tool. A turn that is running or waiting for approval,
  an exhausted budget, inconsistent memory, a deleted machine, or an outstanding
  workspace/verify migration blocks the handover through the existing checks.
- The successor retains person, machine, model/provider binding, directory, mode
  and verify command. OptChat log, summaries and persisted view are copied through
  the existing checked handover. Usage rolls up to the predecessor's budget.
- Prompt fragments are the existing accepted team/person notes. They refresh from
  their authoritative rows. Skill publication still requires its existing admin
  authorization and passing evaluation; reload selects published versions, records
  their IDs, and uses the existing frozen index and version-pinned skill loader.
  Teammate-managed preambles, native-provider sessions and subagents cannot be
  reloaded independently by this endpoint.
- `tools` selects registered implementations. Omit it to inherit the predecessor's
  selection; `[]` disables every model-callable tool. Unknown names are refused;
  duplicate names normalize to one. Children and later model successors inherit
  the selection. `skill` may be selected before any skill is published, but is only
  offered when the new thread has an index. A fabricated call to a disabled tool
  is refused by the runner, even if the model ignores its offered tool list.
- Selection never relaxes approval rules or tool classes. It does not register new
  executables, change tool code, replace compiled system/view prompts, or alter the
  host supervisor. Installing implementations and deploying binaries remain the
  normal reviewed release path. Arbitrary request fields are rejected.

## Version and journal

Each new built-in thread's `thread.created.configuration` records schema version `1`, the
thread ID as its configuration version, sorted tool names, the definitions digest,
the existing prompt/profile digest, sorted skill-version IDs, and a SHA-256 content
digest. The content digest excludes the version ID, so equal contents compare equal.
The definitions digest includes the compiled system/view text and the effective
tool descriptions and schemas; it identifies the loaded code configuration, rather
than enabling executable hot replacement. It is provenance, not an executable
artifact or a deployment compatibility check.

`thread.created.configuration_reload` labels a reload. The predecessor's
`thread.succeeded` records the new version and digest. Both journal entries and the
frozen notes/skill references commit in the existing handover transaction. Private
note text stays in `thread_notes`, under the existing redaction rules, and is never
added to the public configuration metadata. Legacy threads without configuration
metadata retain their previous default tool behavior until an explicit successor
records a selection. A present but malformed tool selection fails closed.

PostgreSQL retains execution authority, authorization, journal and OptChat. Existing
notes and skills retain their lifecycle and storage; this adds no alternative state
store, filesystem watcher, self-modifying binary path or supervisor control channel.
A reload does not promise to rebind arbitrary native vendor context in place.

## Additional clients

All client types use the same authenticated AHP WebSocket endpoint:
`/api/v1/teams/{team}/machines/{machine}/ahp`. Initialize at protocol `1.0.0`,
list/subscribe to sessions, dispatch supported actions and reconnect with the last
server sequence. After a REST reload, subscribe to `ahp-session:/<new-thread-id>`
or `ahp-chat:/<new-thread-id>`. The existing host re-resolves identity and machine
access on dispatched actions, event delivery and periodic access checks. A new UI
or CLI does not gain execution authority by attaching.

ACP is the internal adapter protocol. An ACP-speaking adapter still enters through
the Hearth provider registry and admitted machine/person/thread/run scope. It is
not a second client ingress or a way around AHP/control-plane authorization. No new
protocol or raw guest connection is introduced by this work.

## Verification

Focused tests: `configuration_reload`, `thread_successors`, `notes`, `skills`,
`ahp`, and `thread_tools` in `hearth-control`. Evidence and exact executed scope:
[configuration reload receipt](../verification/configuration-reload-2026-10-24/README.md).
