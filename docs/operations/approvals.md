# Tool approvals

Hearth uses the thread's `auto` or `ask` mode. With no team rule, an inside
call runs in `auto`; in `ask`, it waits if it changes something. The three
task-graph writes (`task_add`, `task_claim`, and `task_close`) run in both
modes. Outside calls always wait for a person. The table covers Hearth's
built-in and optional tools; a tool is offered only when its configuration and
thread allow it. Embedder-supplied extra tools have their own specifications.

`bash` in `ask` runs without waiting only when `read_only::command` proves
that every command in the chain only reads. It accepts at most 10,000
characters and rejects anything it cannot parse as a plain chain, including
redirections, substitutions, expansions, globs, assignments, grouping, control
flow, or backgrounding. Each program and its arguments must pass its known-safe
rule; `git` is never treated as read-only. An unproved command waits.

Team rules apply in this order:

1. A matching `deny` refuses the call in either mode; no one can approve it.
2. A matching `ask` holds it for a person in either mode.
3. An outside call waits, even if an `allow` rule matches.
4. A matching `allow` lets an inside call run.
5. Otherwise, the thread mode decides using the defaults below.

Rules match a tool name and, for `bash`, may match an argument prefix. A deny
rule helps prevent mistakes; it is not a security boundary against a script or
another interpreter.

The table's `Changes` column is the declared tool flag. For `bash`, the
`Ask` column assumes the command is not proved read-only. A future
`desktop_submit` and coordinate-click operation must wait in either mode; they
are not yet built and therefore do not appear in the current inventory.

| Tool | Class | Changes | Auto | Ask |
|---|---|---|---|---|
| `agent_result` | inside | false | runs | runs |
| `ask` | outside | false | waits | waits |
| `ask_teammate` | outside | true | waits | waits |
| `bash` | inside | true | runs | waits |
| `board_post` | inside | false | runs | runs |
| `board_read` | inside | false | runs | runs |
| `date` | inside | false | runs | runs |
| `debug` | inside | true | runs | waits |
| `desktop_act` | inside | true | runs | waits |
| `desktop_look` | inside | false | runs | runs |
| `desktop_wait` | inside | false | runs | runs |
| `edit_file` | inside | true | runs | waits |
| `expose_port` | inside | true | runs | waits |
| `fleet_cancel` | inside | true | runs | waits |
| `fleet_complete` | inside | true | runs | waits |
| `fleet_create` | outside | true | waits | waits |
| `fleet_enqueue` | outside | true | waits | waits |
| `fleet_status` | inside | false | runs | runs |
| `html_render` | inside | false | runs | runs |
| `integration_run` | outside | true | waits | waits |
| `list_agents` | inside | false | runs | runs |
| `lsp_find` | inside | true | runs | waits |
| `lsp_rename` | inside | true | runs | waits |
| `machine_status` | inside | false | runs | runs |
| `note` | inside | false | runs | runs |
| `papercut` | inside | false | runs | runs |
| `propose_goal` | inside | false | runs | runs |
| `read_file` | inside | false | runs | runs |
| `skill` | inside | false | runs | runs |
| `spawn_agent` | inside | true | runs | waits |
| `spec_get` | inside | false | runs | runs |
| `spec_graph` | inside | false | runs | runs |
| `spec_list` | inside | false | runs | runs |
| `spec_refresh` | inside | false | runs | runs |
| `spec_search` | inside | false | runs | runs |
| `spec_validate` | inside | false | runs | runs |
| `steer_agent` | inside | true | runs | waits |
| `stop_agent` | inside | true | runs | waits |
| `task_add` | inside | true | runs | runs |
| `task_claim` | inside | true | runs | runs |
| `task_close` | inside | true | runs | runs |
| `task_ready` | inside | false | runs | runs |
| `task_show` | inside | false | runs | runs |
| `teammate_result` | inside | false | runs | runs |
| `thread_search` | inside | false | runs | runs |
| `todo` | inside | false | runs | runs |
| `try_in_clone` | inside | true | runs | waits |
| `write_file` | inside | true | runs | waits |
| `zoom` | inside | false | runs | runs |
