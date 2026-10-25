# Stock AgentBox 0.33 provider-read path

Read-only source audit; no vendor patches or timeout increases.

`GET /api/v1/system` awaits `providersWithFreshness`, including image/context fingerprint work. `/api/v1/health` reports `version` from the same running-process `AGENTBOX_CLI_VERSION` source. Hearth commit 59664c8 switches only release qualification to that lightweight endpoint.

No equivalent thin, fresh per-resource ownership/state/absence HTTP seam was found:

- `boxes/[id]/route.ts:10` calls full `readState()` then finds the resource.
- Internal `box-facts.ts:119–132` has `boxFact(id, {withState:true})`, but no public route exposes it. Docker state uses a bounded three-second probe; on failure state can be omitted. Cloud uses `rec.cloud.lastState`.
- Relay `/admin/box-status` and `/admin/registry` return store snapshots or registration metadata, not provider absence probes.
- `hub-backend.ts:287–300` retains prior cloud state when SDK probes fail. `boxes?live=1` must not be assumed to establish fresh cloud state.
- The full Docker read path includes sequential tmux/session probes per running box. Concurrent inventories may amplify that work; this is an untested hypothesis, not a proved cause of the recorded timeouts.

A prior real measurement returned /system HTTP200 in 1.18s and /boxes?live=1 HTTP200 in 43.64s, over Hearth's unchanged30s read bound. The final health-fixed run still recorded read failures and exhausted its shared model budget. One collected proposal and zero publications are its result. Warming the Hub and SSD database/Docker placement did not establish a successful composition.

A useful next isolation, if AgentBox remains in scope, is one inventory versus two concurrent inventories with exact owned containers running and coordinator polling quiescent. Serializing inventories should be considered only if that demonstrates request amplification; cached state must not be substituted for ownership/absence evidence. The ongoing native Heartbox replacement has its own host RPC lifecycle and needs independent qualification.

Source inspected from the retained stock package copy at `/private/tmp/agentbox-audit-01a1722f/`; this audit did not execute provider actions. See the dedicated egress audit for network behavior; this note makes no egress claim.
