# Remaining agent authority boundary

Status: open. The routine session and teammate-context changes do not complete
agent identity separation. Keep Script and enterprise MCP disabled until their
own qualification gates are met.

The existing native gateway grant is a signed, short-lived credential scoped
to a person, team, machine, thread, provider session, run and route. Normal
HTTP authentication instead looks up the digest of a human CLI or web session.
That is a useful credential boundary, but the internal thread code still
constructs `Principal::User` for actions on the starter's behalf. Therefore an
audit of a downstream service operation can attribute agent work to the person
without expressing that an agent initiated it. The public authorization API
also has no agent principal on which to express a distinct deny for approvals,
mode changes or machine administration.

A second, separate limit is the guest OS boundary. Hearth's architecture says
managed code shares the initiating person's Unix identity; the CLI stores its
human bearer in that person's configuration directory. If a human credential is
placed in that same guest identity, file permissions for that UID do not stop
agent code from reading it. A distinct enum alone cannot distinguish a stolen
human bearer from the human. Do not claim otherwise, and do not treat guest
headers or an arbitrary UID as proof of agent identity.

The remaining implementation must:

1. Introduce an agent actor with authenticated person, thread, run and lease
   scope. Only a gateway-issued credential or a trusted in-process admission
   may create it; ordinary human sessions stay human sessions.
2. Route actual agent-initiated service operations through that actor, and
   deny approvals, thread mode/budget changes, approval-rule changes and
   machine lifecycle administration unless a separately journaled human
   decision authorizes a narrowly identified operation. Preserve existing
   access rechecks and uncertainty handling for approved tool effects.
3. Record agent initiation and the person on whose behalf it acts in the
   append-only audit and thread journal, without converting a human approval
   into an agent decision. Migrate existing databases without rewriting history.
4. Keep human session credentials out of Hearth-managed guest flows and
   qualify a credential isolation or proof-of-possession design for any guest
   where same-UID code could access a human token. Arbitrarily copied credentials
   cannot be protected by file permissions against code running as that user.
5. Demonstrate with public-path red/green tests that an agent credential cannot
   approve itself, change mode, administer machines, cross its bound thread or
   run, or continue after revocation, while an authorized human and an approved
   agent tool retain their intended behavior. Exercise audit failure and restart
   boundaries with a restricted database role.

Enterprise MCP adds a separate unfinished path: the outgoing exchange remains
feature-gated and unwired. The experimental inbound MCP route maps verified
AuthPlane identities to existing users, but normal server startup rejects its
configuration until the provider and authority gates pass. The provider topology
has not passed real enterprise offboarding and automatic key-rotation
qualification. Do not treat the native gateway grant as an ID-JAG or as proof
of enterprise-provider policy.

## Enterprise prototype verification, 2026-11-05

The isolated candidate contains a compile-time `enterprise-mcp` prototype. Its
outgoing exchange has no runtime gateway integration. Its ten focused tests passed after
the resource exchange was corrected to send only the IdP-granted scope. Both
the ordinary and narrowed-scope assertions failed before that fix and passed
afterward. The latest non-test feature build passed with 20 unused-code warnings
because the prototype is unwired; the default build passed without the feature.
A separate AuthPlane profile validates pinned IdP provenance and the provider's
federated subject form. It verified a live v0.2.3 token in a loopback-only
fixture; that fixture failed without the profile and passed with it restored.
A later isolated test sent an AuthPlane access token through the experimental
MCP route under the restricted database role; normal startup still refuses that
configuration. These checks do not establish account linking, journaled outgoing
exchanges or a production gateway. The provider fixture found that deleting a subject mapping
did not revoke an already-issued token, so production offboarding and topology
remain unqualified.

Sources: https://modelcontextprotocol.io/extensions/auth/enterprise-managed-authorization
and https://github.com/AuthPlane/authserver/blob/main/docs/reference/compliance.md

## MCP bearer boundary, 2026-11-05

The existing `/mcp` handler previously checked only that an Authorization
header existed. A malformed header combined with a valid same-origin,
CSRF-protected browser cookie therefore fell back to cookie authentication,
despite MCP requiring a bearer. A real-router regression returned 200 before
the fix and now requires 401; the handler checks for a parsed bearer before
calling the general authentication helper. This closes that route-specific
boundary but does not solve the separate same-UID human-credential exposure
described above.
