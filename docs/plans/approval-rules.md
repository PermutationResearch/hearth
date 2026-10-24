# Team approval rules: deny, ask and allow

**Status:** phases 1 and 2 built 2026-10-23 (branch `feat/approval-rules`).
See [Phase 1 as built](#phase-1-as-built) and [Phase 2 as built](#phase-2-as-built).

**Why.** The labs let people write their own rules on top of a mode:
- Claude Code has `deny`, `ask` and `allow` rules, evaluated in that order;
- Codex has `.rules` files with `forbidden`, `prompt` and `allow`, where
  the strictest match wins.

An ask rule prompts even in the most permissive mode (Claude Code's
`bypassPermissions`). Sources are in
[read-only commands](../verification/read-only-commands-2026-10-22/README.md),
"What the labs do".

Hearth has the modes ([T-D4](slice-threads.md)) and one fixed override: an
*outside* tool always waits. A team cannot say:
- "never run `rm -rf`";
- "always ask before `git push`, even in `auto`";
- "`make check` may run in `ask` without waiting".

This plan adds those rules, kept per team.

## What a rule is

- **One row per rule**, with:
  - **a decision:** `deny`, `ask` or `allow`;
  - **a tool:** a tool's name (`bash`, `write_file`, `spawn_agent`, …);
  - **for `bash` only, a command:** an argv prefix such as
    `["git", "push"]`. The rule matches a command whose words begin with
    those words. This is Codex's `prefix_rule` shape: exact words, no globs;
  - **a reason**, one line of up to 300 characters. The person sees it when
    a call waits; the model sees it when a call is denied.
- **A rule with no command** matches every call of that tool:
  - `deny debug` refuses the debugger;
  - `ask spawn_agent` holds every subagent.
- **Not in the first version:** path rules for the file tools (for example
  "ask before writing under `deploy/`"). Matching paths safely needs
  symlink and `..` handling, so they come later.

## How a call is decided

Every call is decided in this order. The first step that applies wins.

1. **A matching `deny`** refuses the call in every mode.
   - It ends as `denied`. The model gets "Denied by the team's rule #12:
     <reason>. It did not run.", the way a person's denial reads today.
   - The thread goes on.
   - No one can approve it; the rule must be removed first.
2. **A matching `ask`** holds the call for approval in every mode, `auto`
   included. The `tool.pending` event and the notification name the rule.
3. **An outside tool** waits, as today. An allow rule cannot skip it (a
   decision for the owner, below).
4. **A matching `allow`** runs the call without waiting. It only changes
   anything in `ask`, since in `auto` an inside call runs anyway.
5. **The mode decides:**
   - in `ask`, a change waits, while a call that only reads (including a
     `bash` command `read_only::command` accepts) runs;
   - in `auto`, an inside call runs.

**Deny beats allow wherever both match**, as in both labs.

**This is one pure function**, `tools::decide(spec, mode, arguments, rules)`.
It returns `Run`, `Wait(reason)` or `Refuse(rule)`. The existing
`needs_approval` becomes its steps 3 and 5.

**When rules are read.** Rules are read at each call, as the mode is, so a
new or removed rule applies from the next call. A thread does not freeze
them, unlike notes: a rule is policy, and a removed deny must stop
applying at once.

**An approved call is checked again before it runs.** If a deny rule was
added while it waited, it is refused at that point. An approval cannot
outrun a later deny.

## Matching `bash` commands

Commands are parsed in two ways, because allow and deny fail in opposite
directions:

- **Allow is strict.** It uses `read_only.rs`'s word-only parser: plain
  words joined by `&&`, `||`, `;` and `|`.
  - Each command in the chain must match an allow rule or be read-only;
    otherwise the chain goes to step 5.
  - A command the parser refuses is never allowed by a rule.
  - Claude Code works the same way: an allow rule must match every
    subcommand, and unparseable commands are never pre-approved.
- **Deny and ask are lenient.**
  - They look for the rule's words at every command position the text
    could hold:
    - after any `;`, `&&`, `||`, `|` or `&`;
    - inside `( … )`, `$( … )` and backticks;
    - inside the script of `sh -c '…'` or `bash -c '…'`;
    - after the wrappers `timeout`, `nice`, `nohup`, `time`, `command`
      and `env`, and after `NAME=value` assignments.
  - Quotes are removed before matching, so `g"i"t push` is `git push`.
  - A path is matched by its last part, so `/usr/bin/git push` is
    `git push`.
  - Codex keeps a separate loose parser for the same job. Its documentation
    says that parser can find dangerous commands but "must not be used to
    prove that a command is safe".

**What rules do not stop**, as Claude Code's documentation also says.
- Rules match the command's text. An agent can still run what a rule names
  through a script it wrote (`./push.sh`), a variable (`$CMD`), `python -c`,
  an alias or a function.
- **A deny rule is a guard against mistakes, not a security boundary.** The
  boundaries stay where T-D4 puts them:
  - no credentials on machines;
  - outside tools for anything that leaves through Hearth;
  - the host's per-machine egress filter;
  - every command journaled.
- The rules page says so where rules are added.

## Storage (migration 48)

- **`approval_rules`:**
  - `id` (bigserial) and `team_id`;
  - `decision`, with a `CHECK` for `deny`, `ask` or `allow`;
  - `tool` (text);
  - `command` (`text[]`, NULL for a whole-tool rule), with:
    - a `CHECK` that only `bash` rules have one;
    - 1–16 words, each 1–100 characters, with no control characters;
  - `reason` (1–300 characters, one line);
  - `created_by` and `created_at`;
  - `removed_by` and `removed_at`.
- **Rows are never edited or deleted.** Removal happens once and is the only
  change, as for notes (a trigger holds this). Changing a rule means
  removing it and adding another.
- **A cap of 200 active rules per team**, held under a per-team advisory
  lock, as the notes cap is.
- **Redaction.** `approval_rules` joins `redaction_stores` for `command` and
  `reason`. The redaction scanner's store list must name it;
  `the_scanner_knows_the_stores_the_database_lets_it_redact` fails until it
  does.
- **Calls:**
  - `thread_tool_calls` stays as it is;
  - the `tool.pending` payload gains `rule` (id, decision, tool, command,
    reason) when a rule held the call;
  - a refused call writes `tool.denied` by the system, with the rule's id,
    and the usual `tool.result` with `"denied": true`.

## Who edits them

- **Team admins add and remove rules**, through a new action,
  `Action::ManageApprovalRules` ("team.rules"). This follows
  `ManageNotes` and `ManageSkills`: `team_admin`, and the authorization
  table test gains its row.
- **Any team member can list them**, so a person can see why a call waited.
- **The agent cannot change rules:** no tool touches them.
- **Every add and removal is audited** (`audit::record`) in the same
  transaction: who, which rule, and the decision. The audit holds the
  rule's id, never its text.
- **Rules apply to every thread in the team:** a person's threads,
  subagents, successors, routines, loops and teammates.
  - An `ask` rule holds a routine's call just as it holds a person's. The
    thread's starter is notified, as for any approval today. For a routine,
    that is the person it runs as (`runs_as`).
  - A deny rule refuses it.

## API, CLI and console

- **API:**
  - `GET /api/v1/teams/{team}/approval-rules` for members;
  - `POST /api/v1/teams/{team}/approval-rules` for admins, with
    `{"decision", "tool", "command"?, "reason"}`;
  - `DELETE /api/v1/teams/{team}/approval-rules/{id}` for admins.
  - A request naming an unknown tool, or a command on a tool other than
    `bash`, is refused with 400.
- **CLI:**
  - `hearth rules list <team>`;
  - `hearth rules add <team> deny|ask|allow <tool> [--command 'git push'] --reason '…'`;
  - `hearth rules remove <team> <id>`.

  The command is split as `sh` would split plain words. A command that is
  not plain words is refused.
- **Console:**
  - the team page lists the rules, with Add and Remove for admins, and
    states what rules do not stop;
  - an approval card held by a rule shows "Held by the team's rule: ask
    before `git push`" and its reason;
  - a call refused by a rule shows the rule.

## Tests and red proofs

**Tests:**
- **The decision function** (`tests/approval_rules.rs`, pure). One table
  covers mode × class × the rules that match, with the expected `Run`,
  `Wait` or `Refuse`, in the style of `authz_table`. It includes:
  - deny over allow;
  - ask in `auto`;
  - an outside tool with an allow rule;
  - an allow rule in `ask`;
  - no rules at all, which must give today's behaviour.
- **Matching** (same file):
  - an argv prefix matches, and matches the first words only
    (`git push` does not match `git pushx` or `echo git push`);
  - allow:
    - every command in a chain must match;
    - a refused parse is never allowed;
    - a read-only command plus an allowed one runs;
  - deny and ask find the words:
    - in a chain;
    - in `( … )`, `$( … )` and backticks;
    - in `sh -c '…'`;
    - after `timeout 5` and after `FOO=1`;
    - through quotes;
    - after a path.
- **End to end** (`tests/thread_tools.rs`, real PostgreSQL and the test
  sshd):
  1. In `auto`, an `ask` rule on `git push` holds `git push origin main`.
     The pending event names the rule, and once approved the command runs.
  2. A `deny` rule on `rm -rf` refuses the call. The model is sent the
     reason, nothing ran (its marker file is absent), and the thread goes
     on.
  3. In `ask`, an `allow` rule on `touch` lets `touch made.txt` run without
     waiting, while `mkdir x` still waits.
  4. A removed rule stops applying at the next call.
  5. A call approved after a deny rule was added is refused before it runs.
  6. Another team's rules never apply.
  7. A subagent's call is held by its team's `ask` rule.
- **The API:**
  - a member can list rules but is refused adding or removing them (403);
  - an admin can add and remove them, with an audit row each time;
  - a 201st rule is refused;
  - an unknown tool, or a command on another tool, is refused (400);
  - a person outside the team gets 404.
- **Storage:**
  - the immutability trigger refuses an edit;
  - removal happens only once;
  - the redaction coverage test names the new store.

**Red proofs** (planned mutants, each red at its own test):
- deny ignored;
- ask ignored in `auto`;
- allow checked before deny;
- allow applied to a refused parse;
- a chain allowed when one command matches;
- the lenient match skipping `$( … )`;
- quotes not removed;
- another team's rules applied;
- a removed rule still applied;
- no re-check at approval;
- a member allowed to add a rule;
- the audit row missing.

## Phases

1. **Rules and their effect:**
   - migration 48 and the decision function;
   - both matchers;
   - `threads/calls.rs` at the call and again at approval;
   - the API, the CLI and the audit;
   - the redaction coverage;
   - the tests and red proofs above.
2. **The console:** the rules section and the held-by-rule cards.
3. **Later, each a decision for the owner:**
   - path rules for the file tools;
   - instance rules set by the operator in `control.toml`, which no team
     can override, like Claude Code's managed settings;
   - rules a person sets for their own threads.

## Decisions for the owner

- **Can an `allow` rule skip an outside tool's approval?** The
  recommendation is no. T-D4 says what leaves the machine asks first, and
  an allow rule would turn that into a team setting. Claude Code's allow
  rules do pre-approve most tools, but not writes to its protected paths.
- **A deny: refuse and go on, or end the turn?** The recommendation is to
  refuse and go on, as a person's denial does, so the model can try another
  way.
- **Do rules apply to routines, loops and teammates?** The recommendation
  is yes. Otherwise a team's `deny rm -rf` would not cover its unattended
  work.
- **Which wrappers to look through**, beyond `timeout`, `nice`, `nohup`,
  `time`, `command` and `env`. Claude Code also strips `stdbuf`, a bare
  `xargs` and zsh's `noglob`.
- **Instance rules** in `control.toml`, phase 3 above, or sooner.

## Phase 1 as built

The owner asked for the work to be done as judged best, so phase 1 takes
the recommendation on each decision above: an allow rule never skips an
outside tool; a deny refuses the call and the thread goes on; rules apply
to every thread of the team, routines, loops, teammates and subagents
included; instance rules wait for phase 3.

Where the build differs from the text above, and why:
- **Allow needs an allow rule for every command of the chain.** A
  read-only command no longer counts as allowed. The repair (`4a4a029`)
  retired `read_only.rs`, and an argv prefix proves nothing about an
  executable's effects, so no rule widens into an implicit approval. The
  word-only parser lives in `approval_rules::plain_commands`.
  **Decided 2026-10-24, pending:** the owner is restoring `read_only.rs` on
  `fix/repair-2026-10-23`. Once that lands, allow follows the original
  text: each command of a chain must match an allow rule *or* be
  read-only, and then the chain runs without waiting in `ask`.
- **`command` is `jsonb`** (an array of words), not `text[]`: historical
  redaction covers `text` and `jsonb` columns only. The API takes words of
  1–100 characters; the database allows 200, so a redaction marker that
  lengthens a word still fits.
- **Wrappers.** The lenient match looks through the six named above and
  Claude Code's three (`stdbuf`, `xargs`, `noglob`), their options, a
  duration or priority, and the shell words that come before a command
  (`if`, `then`, `do`, `{`, `!` …).
- **A rule's refusal** writes `tool.denied` and `tool.result` by the
  system. Migration 48 lets a call go from `proposed` or `approved` to
  `denied`. It records no papercut: the rule is working as meant.
- **A person outside the team gets 403**, as on every other team route,
  so a missing team and a forbidden one read the same.
- **The tests are in `tests/approval_rules.rs`**, not `thread_tools.rs`,
  so they stayed clear of the repair's changes to that file. The branch
  was rebased onto the repair on 2026-10-24.

Not covered by phase 1:
- a read-only call run again after a restart (`run_again`) is not decided
  again;
- provider-native sessions (Claude Code, Codex over ACP) ask for
  permission through their own route, which team rules do not decide.

## Phase 2 as built

- **The rules page** is its own team page, `/rules/<team>` ("Rules" in the
  sidebar), beside Notes and Skills rather than on the Members page. Every
  member sees the rules, what each matches and why, who added it and when.
  Team admins and owners get Remove and an Add form. The form takes a
  command only for `bash`, as plain words (the CLI's rule), and states
  what rules do not stop.
- **A held call** names its rule on the approval card and on its row in the
  journal: "Held by the team's rule #14 (ask before `git push`): Pushes go
  through review first." The rule links to the rules page. A subagent's
  waiting note in its parent names the rule too.
- **A refused call** says "Refused by the team's rule #12 (deny `rm -rf`):
  …" on its row. A person's denial of a call a rule held keeps naming that
  rule.
