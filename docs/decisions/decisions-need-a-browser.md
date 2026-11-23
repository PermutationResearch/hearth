# Decisions need a browser

**Status:** decided by the owner, 2026-11-04, closing audit findings A1 and A2
(`claudedocs/2026-11-04-hearth-harness-audit.md` in the owner's workspace).

## The problem

A person's CLI token and an outside agent on their computer are the same
credential: anything that can read the token file holds it. With it, an agent
could approve its own tool calls, switch a thread to auto, share a machine,
stop or delete machines, and leave an `auto` routine running in the person's
account after the token expired. The journal recorded the person as the decider.

## The rule

Authority is taken away from the token, on the server. The check is on
`Principal`, in the service methods, so no way in can miss it: HTTP, the Agent
Host Protocol socket and MCP all carry the same `Via`.

| `Via` | Comes from | Refused a browser decision? |
|---|---|---|
| `Browser` | a session cookie, with matching Origin and CSRF header | no |
| `Token` | a bearer token from `hearth login` | **yes** |
| `Internal` | no request: the control plane acting on a decision it already has | no |

### Decisions

| Decision | CLI token | Browser |
|---|---|---|
| Read, list, attach | yes | yes |
| Deny a tool call or provider permission | yes: it only reduces authority | yes |
| Reject a fleet landing | yes: it only reduces authority | yes |
| Approve a fleet landing | no | yes |
| Land a subagent's worktree | no | yes |
| Import a Heartbox review | no, names its review page | yes, from that page, naming the manifest hash it showed |
| Approve a tool call or provider permission | no, prints a decision link | yes |
| Answer a question | no, prints a link | yes |
| Switch a thread to auto, start a thread in auto | no, prints a link | yes (*) |
| Share a machine, add a member, change a role | no, prints a link | yes (*) |
| Standing approval rules, add or remove | no, prints a link | yes (*) |
| Auto on a routine, teammate, loop or goal run | no | yes (*) |
| Approve a purchase, issue an evaluation or upstream grant, register a key | no | yes (*) |
| Allow a network destination, change a quota, create a router | no | yes |

(*) Also needs a sign-in within the last ten minutes. Starting a thread in auto
from the console is the exception: it is routine, so it needs only a browser.

### Machines

The brief's rule is amended. It read "an external client must not control machine
lifecycle". It now reads: **an external client must not create, destroy or
interrupt a machine.** Waking a stopped machine it can already reach is not that.

| Action | CLI token | Browser |
|---|---|---|
| Start a stopped machine the person can reach | yes, 30 an hour | yes |
| Create, stop, delete, restore, fence, resize, clone, reprovision | no | yes |
| Revert a thread (it restores files) | no | yes |

A token starting a running machine is a no-op. A token cannot start a machine in
any other state. Its starts are counted from the audit log.

### Routines

A routine with no mode asks, whoever made it. `auto` needs a recent sign-in, and
a token can neither change nor run an `auto` routine, because either would let it
run what it likes with nobody present. A routine a person set to `auto` in a
browser keeps firing as them: that is the person's decision, recorded.

### Decision links

`hearth thread approve` is refused with a link: one decision (thread, call and a
random token, stored only as a hash), one use, fifteen minutes. The page shows the
tool, its arguments and their digest, the thread and the machine. Opening it
changes nothing; only a POST with the CSRF header approves. The link carries no
authority: the browser session using it must be allowed to make this decision.

### The record

Every audit row made by a person's session names it (`detail.session`: `web` or
`cli`), and so do `tool.approved` and `tool.denied` in the journal.

## What this does not stop

- **A token still reaches the machine as the person.** `ssh-cert`, `tunnel`,
  `terminal` and person commands stay open to it, because Heartbox and the CLI
  depend on them. Whatever a token holder runs that way is not gated here.
- **A token can still message a thread already in auto**, ask a teammate already
  in auto, and create Heartboxes and fleets. Those use authority a person gave
  earlier, or are bounded by their own limits.
- **An agent that can read the browser profile holds the cookie.** The recent
  sign-in check narrows that to ten minutes after a sign-in; it does not close it.
  A passkey assertion per decision would. Not built.
- **Signing in again is only as strong as the identity provider.** One that keeps
  its own session may not ask for a password. Not tested against Dex.

## Consequences

- Scripts and smoke tests that create machines or approve with `hearth` need a
  browser session instead.
- A console form that asks for `auto` can send a person to sign in, and they retry.

## 2026-11-22: fleet landings and heartbox imports

Found while drafting an approval inbox: two decisions had no browser check on the
path from their route to their decision, and were not in the table above.

- **Fleet landing** (`fleet/store.rs` `decide_review`): any person with editor or
  owner access could approve, through any `Via`. The owner decided it needs a
  browser. Approving now calls `require_browser`; rejecting stays open to a token,
  like denying a tool call, since it only takes authority away. Test:
  `a_cli_token_may_reject_a_landing_but_not_approve_one` (`tests/fleet_store.rs`).
- **Heartbox import** (`heartbox/publisher.rs` `import`, also reachable as the
  `heartbox_import` MCP tool and `hearth heartbox import`): a token holder,
  including an agent with the MCP tool, can publish a reviewed package into a
  project. The owner decided it needs a browser, decided from a review page rather
  than a decision link: a link carries the decision in its URL, easy to click blind,
  forward or replay, while the page renders the import from the server's records.
  `/heartboxes/{session}/reviews/{review}` in the console shows the heartbox, its
  source, the review, base and head, the bundle and manifest hashes and every
  file's change. Approving posts the manifest hash it showed; `Publications::import`
  refuses a token (naming the page) and any hash other than the review's. Tests:
  `an_import_needs_a_browser_and_the_manifest_hash_it_was_shown`
  (`tests/fixtures/heartbox_publication_cases.rs`), the HTTP front-door journey, and
  `web/console/tests/heartbox-review-page.test.tsx`.

## 2026-11-23: worktree landings

Found while reviewing PR #15 for merging: landing a subagent's worktree
(`threads/landing.rs` `land_worktree`, `POST .../worktrees/{id}/land`) checked the
person's role and that they started the work, through any `Via`. A token holder could
merge the child's branch into the parent's and run a check command of their choosing
as the person, which is more than an approved fleet landing does. Landing now calls
`require_browser` before anything else. Test: `a_cli_token_cannot_land_work`
(`tests/worktree_landing.rs`); red proof `tests/mutations/land-needs-a-browser`.
