# Threads: the built-in agent — plan

Status: **approved 2026-10-17 (T-D1 to T-D5 as written; the revised T-D4, T-D11 and T-D12 with the start of piece 3). T-D13 added in piece 3 from your notes on thin agent definitions. Pieces 0–7 done (piece 7, changes and worktrees, added at your request), and the live run passed with Claude Sonnet 5.5 via OpenRouter (below). T-D15, prompt caching on OpenAI-compatible routes, done after the live run. Piece 8, routines (T-D16), done from your note on persistent teammates. Piece 9, pictures in replies (T-D17: incremental SVG and Pele diagrams), done at your request.**

Piece 9 evidence (2026-10-17): pictures in replies (T-D17).
- **Console:**
  - `visuals.ts`: fences, the prefix-closing SVG parser, marks and titles.
  - `components/AgentText.tsx`: prose, code, `Drawing`, `Diagram` and the double-buffered `Picture`.
  - `mermaid.ts`, `mermaid.worker.ts` and `mermaidRender.ts`: Pele in a worker with a 3 s limit.
  - The thread view uses all of it, for stored replies and the live stream.
  - Pele is a separate chunk (about 238 KB gzipped), loaded only when a diagram appears.
- **Server:** one sentence in the system prompt (it changes the profile digest of new threads).
- **Tests:**
  - 6 unit tests on the parser, including one that every prefix of a sample chart parses as well-formed SVG, character by character;
  - 6 component tests: the title as alt text, mid-stream drawing, no inline SVG and no script in the page, double-buffering, nothing shown before marks, source for an undrawable SVG;
  - 4 diagram tests with Pele itself;
  - 81 console tests in all.
- **Red proofs:** 11 of 11 (closing open elements, waiting on a partial tag, a quoted `>`, a cut entity, the namespace, image not inline SVG, skipping a broken version, swapping only once drawn, nothing to see, Mermaid lines, Mermaid drawn).
- **`scripts/smoke-visuals.sh`:** Playwright 4 of 4 at phone and desktop widths, against the whole stack with a slowly streaming scripted model.
  - An SVG chart is drawn mid-stream with bars but not yet its last label, then finished and named by its `<title>`.
  - A Mermaid flowchart is drawn mid-stream with its first nodes, then finished by Pele.
  - The browser decoded each image (`naturalWidth > 0`). axe found no violations; nothing scrolls sideways.
  - Screenshots, including mid-stream ones: `~/hearth-console-e2e/visuals-2026-10-17` on the Mac.
- **Found and fixed by the smoke:**
  - a viewBox-only SVG stretched to the full column (now at most 40rem);
  - blank frames while the image swapped (now double-buffered);
  - early versions with nothing to see (now skipped).
- **Workspace:** 550 passed, 0 failed; clippy clean.
- **Not tested:** the 3 s worker stop on a hostile diagram (jsdom has no workers, and no smoke sends one); Firefox and WebKit.

Piece 8 evidence (2026-10-17): routines (T-D16).
- **Migration 0011:** `routines` and `routine_firings`, plus `threads.routine_firing_id`.
  - A routine keeps its identity, and a removed one stays removed.
  - A firing's outcome is written once; nothing is deleted or truncated.
  - Each routine and due time is unique.
- **`schedule.rs`:** five-field cron on `jiff`, with shorthands, names, steps and lists. Both day fields restricted means either one; 7 is Sunday.
  - Times in a daylight-saving gap fire once the clocks have moved; a repeated time fires the first time only.
  - The search looks five years ahead, so `0 0 30 2 *` is refused as "never fires".
  - `jiff` now uses the system's zoneinfo, with a bundled copy as fallback.
- **`threads/routines.rs`:**
  - create, change, pause, resume, remove, run now, and the firing history;
  - the scheduler (`fire_due_routines`, every `routine_tick_secs`, default 15 s);
  - the busy skip, missed times firing once, pausing on a refusal, and settling firings cut off by a restart;
  - the five-minute minimum interval (`routine_min_interval_secs`).
  - Firings go through the same `create` as a person's thread, titled with the routine's name and local time; a firing run by hand is marked "(by hand)".
  - Resuming never schedules a time that already fired.
- **HTTP:** `GET`/`POST /api/v1/teams/{t}/machines/{m}/routines`, `PATCH`/`DELETE /api/v1/routines/{id}`, `POST …/{id}/run` and `GET …/{id}/firings`. The authorization table now has 31 columns. Threads carry `routine_id` and `routine_name`.
- **CLI:** `hearth routine list|add|edit|pause|resume|run|firings|rm`.
- **Console:**
  - a Routines card on the machine's threads page: schedule and zone, the next time, who it runs as, the last firing linked to its thread, why Hearth paused it, and Run now, Pause/Resume, Edit… and Remove… for editors;
  - a form that sends only what changed;
  - "Started by the routine …" on its threads.
- **Found and fixed on the way:**
  - At phone width the header has run past the screen's edge since piece 6, and the worktree path in a thread's subtitle since piece 7 (409 and 422 px wide in a 375 px viewport).
  - The e2e sideways-scroll check compared against `window.innerWidth`, which mobile emulation widens to fit overflowing content, so it never caught them.
  - It now compares against the configured viewport. Nav links and subtitles wrap.
- **Tests:**
  - Rust: 7 schedule tests (exact instants in New York across both 2026 clock changes), 7 routine tests against Postgres and the scripted model, and the authorization table.
  - Console: 6 Vitest tests.
- **Red proofs:**
  - 15 of 15 in `routines.rs`, the migration and the thread link;
  - 5 of 5 in the cron evaluator (including a firing time in the past during the repeated hour);
  - 6 of 6 in the console;
  - the new width check fails with the header fix removed ("routines scrolls sideways (409 > 375)").
- **`scripts/smoke-routines.sh` on a real Firecracker machine: 26 of 26 checks, plus Playwright 3 of 3 at phone and desktop widths.**
  - The scheduler fired `* * * * *` on its whole minute, 0 s late; its thread wrote to `/root/routine.log` on the machine, as alice, titled `logger · <date> <time> UTC`.
  - Paused; a viewer could not run it; "run now" ran it again (2 lines in the log, "run by alice@example.test").
  - The browser read the card and the thread, then added, paused, resumed and removed a second routine.
  - The paused routine did not fire in the next minute. Removal kept the firings; all four routine actions were audited; the ledger matched the requests.
  - Screenshots: `~/hearth-console-e2e/routines-2026-10-17` on the Mac.
- **Re-run with the stricter width check:** `smoke-changes.sh` 24 of 24 plus Playwright 3 of 3; `smoke-console.sh` 4 of 4.
- **Workspace:** 542 passed, 0 failed (68 suites, `--no-fail-fast`, `-j 2`); fmt and `clippy -D warnings` clean. `smoke-threads.sh` 36 of 36.

Prompt caching evidence (2026-10-17, T-D15).
- **Code:**
  - `provider-http` (the lifted OpenAI-compatible client) takes `prompt_cache`: a breakpoint on the system prompt and the top-level marker. It also reads cache writes from `prompt_tokens_details.cache_write_tokens`, where OpenRouter reports them.
  - `models.rs` turns caching on for the `anthropic` kind and for Claude models on OpenAI-compatible routes; `prompt_cache` per model overrides it.
  - `hearth-testmodel` now reports cache writes the way OpenRouter does.
- **Tests:** 2 Rust tests against the scripted server:
  - markers for a Claude model, and none for another model or when turned off;
  - cache writes counted and priced.
- **Red proofs:** 5 of 5 (each marker, the default, the override, the write field).
- **Live re-run:** the same task as the live run below, through OpenRouter, on a real Firecracker machine. Transcript and report: `~/hearth-console-e2e/live-thread-claude-sonnet-5.5-openrouter-cache-2026-10-17.log` on the Mac.
  - 4 model calls, all `ok`; verify passed first time.
  - 14,246 input tokens: 10,441 read from the cache (73.3% overall; 96 to 97% on every call after the first) and 3,795 written.
  - Per call (input, read, written, output): 3,335/0/3,331/76, then 3,456/3,331/123/171, 3,658/3,454/202/76, 3,797/3,656/139/191.
  - **Cost: 15,692 micro-dollars for 4 calls, against 26,278 for 3 calls without caching.** OpenRouter's account usage rose by $0.0156916: the ledger matches to the micro-dollar. This also confirms the price table: OpenRouter bills Sonnet 5.5 cache reads at $0.10 and writes at $2.50 per million tokens.
  - The key was handled as before: a mode-0600 file in the VM, never printed, deleted after; found on none of the 2 machine disks.

Piece 7 evidence (2026-10-17): changes and worktrees (T-D14).
- **Migration 0010** (`machine_worktrees`). Triggers: only the removal may be written, once, and nothing is deleted.
- **`threads/changes.rs`:**
  - the snapshot script (`GIT_OPTIONAL_LOCKS=0`, sections separated by an ASCII record separator, the diff last and cut at 200 KB on a character boundary);
  - `snapshot_after_run` (only when the run made a machine call), and a snapshot of the open run before a `failed` or budget-stopped ending;
  - `refresh_changes`, `worktrees` (each with its thread's latest snapshot counts), and `remove_worktree` (git `worktree remove`, `--force` only on confirmation; `worktree prune` if the directory is already gone).
  - `reach_as` lets a person's own access open the machine.
  - The worktree script now also reports the repository, root and starting commit.
  - AHP shows a snapshot in the active turn as a short summary of the changed files.
- **HTTP:**
  - `POST /api/v1/threads/{id}/changes` (editor; 201 with the event);
  - `GET /api/v1/teams/{t}/machines/{m}/worktrees` (viewer);
  - `POST …/worktrees/{id}/remove` with `{"force": bool}` (editor; 409 for uncommitted changes or a working thread).
  - The authorization table now has 27 columns.
- **Console:**
  - The Changes panel on each thread: branch, HEAD, base, commits, uncommitted files, a diff per file with counts and colour, the cut notice, and Refresh for editors.
  - The Worktrees list on the machine's threads page: branch, path, thread, commit and uncommitted counts with their age, and Remove… with the second confirmation.
  - Finished tool calls fold into one line.
  - A real accessibility bug found by axe on a subagent's page: links in a subtitle were below AA contrast on the page background (about 4.3:1); they now use the text colour.
- **Tests:**
  - 5 Rust tests against a local sshd with real git:
    - a run records its changes;
    - no snapshot without a machine call, and `{"repo": false}` outside a repository;
    - an editor refreshes (a viewer is refused at the door: a `thread.changes` denial and no `machine.ssh` attempt);
    - a subagent's worktree (base, commit, diff; removal refused while its thread works and while dirty, then forced; branch kept; record rules);
    - a big diff cut.
  - One existing test now counts the snapshot's own certificate.
  - 7 new Vitest tests (52 in all): the diff parser, porcelain status, folding, the latest snapshot, the Changes panel from a journal event with Refresh, and the two-step removal.
- **Red proofs: 10 of 10 Rust, 5 of 5 console.**
  - Two Rust tests had to be strengthened first: the refusal had been tested by status alone, and a second guard returned the same status.
  - The Rust proofs were re-run on their own, after a first run overlapped my console syncs into the same VM copy.
- **`scripts/smoke-changes.sh` on a real NixOS Firecracker machine:** git was added to the image in `images/nixos`. 24 of 24 checks, plus Playwright 3 of 3 (phone, then desktop) with axe and screenshots.
  - A thread outside a repository records `{"repo": false}`.
  - A thread in `/root/repo` records `main` at the first commit, both files, and `+x`, before the turn ends.
  - A viewer's refresh gets 403; an editor's refresh sees a later change and is recorded as theirs.
  - A subagent's worktree is on its own branch from the repository's commit, its snapshot shows `add y` and both lines, and git on the machine lists it.
  - The browser reads the Changes panel and removes the worktree after confirming the discard. Git no longer lists it, the branch keeps `add y`, the record says forced, and `thread.changes` and `worktree.remove` are audited.
  - Screenshots: `~/hearth-console-e2e/changes-2026-10-17` on the Mac.
- **Workspace:** 526 passed, 0 failed (`--no-fail-fast`, `-j 2`); fmt and `clippy -D warnings` clean.

Live run with a capable model (2026-10-17): `scripts/live-thread.sh --base-url https://openrouter.ai/api/v1 --model anthropic/claude-sonnet-5.5 --key-file … --prices 2,10,0.1,2.5 --budget 200000`, on a real Firecracker machine through the whole stack. Transcript and report: `~/hearth-console-e2e/live-thread-claude-sonnet-5.5-openrouter-2026-10-17.log` on the Mac.
- **Why OpenRouter and not a subscription:** the Claude and Codex subscriptions cannot power Hearth's agent. Anthropic's terms forbid intermediating Claude.ai credentials or routing requests through a user's subscription (OpenAI's ChatGPT terms likewise), and T-D8 says API keys or self-hosted models only. OpenRouter is an ordinary API key.
- **The key:** read from the Company OS `.env` into a mode-0600 file in the VM, never printed, and deleted after the run. It was found on none of the 2 machine disks scanned.
- **What the agent did:**
  - `cat /root/AGENTS.md; ls /root /root/fizz` (the system prompt's hint; exit 2, since neither exists);
  - `write_file /root/fizz/fizzbuzz.py`;
  - `python3 /root/fizz/fizzbuzz.py` (exit 0, the 15 lines);
  - then a plain answer that said it had not run the check itself.
  - **Hearth's `verify` passed on its first run**, and the turn completed.
- **The numbers:**
  - 3 model calls, all `ok`, and 3 tool calls; 10,579 input tokens and 512 output; 21 s wall time.
  - Hearth's ledger: 26,278 micro-dollars with the configured price table. **OpenRouter's account usage rose by $0.026278: the same to the micro-dollar.**
- **Found:**
  - **Cache reads were 0%.** Anthropic models through OpenRouter's OpenAI-compatible endpoint cache only with explicit `cache_control` breakpoints, which the client does not send. The prefix itself is stable: Ollama read 96.6% from cache on the same requests.
  - **Follow-up:** add cache breakpoints for Anthropic models on OpenAI-compatible routes, or use the `anthropic` kind with Anthropic's API directly.

Live run (2026-10-17): `scripts/live-thread.sh` with Ollama on the Mac (`http://host.lima.internal:11434/v1`), a real Firecracker machine, the whole stack. Reported, not gated. Transcript and report: `~/hearth-console-e2e/live-thread-qwen2.5-1.5b-2026-10-17.log` on the Mac.
- **`qwen2.5:7b` could not run:** its weights file is missing from the model store on the LaCie drive (the manifest is there, the blob is not), and Ollama answers "model not found". The platform recorded `turn.failed` with the provider's message, plus a `model_error` papercut.
- **`qwen2.5:1.5b`, first attempt:** one reply with neither text nor a tool call. The client rejects that; the turn failed with the reason, and a papercut was recorded.
- **`qwen2.5:1.5b`, second attempt (through a logging proxy, to see the exact requests):**
  - Task: write `/root/fizz/fizzbuzz.py`, run it, report. `verify` checked lines 3 and 15 of the output.
  - The model read the file before writing it (`read_file` failed: no such file), then described its plan in text without calling a tool, three times.
  - Each time Hearth ran the check, which failed, and sent the failure back as a correction. After the third the run ended `failed`, with the command in the reason.
  - 4 model calls, all `ok`; 8,227 input tokens, 739 output; **7,947 read from Ollama's prompt cache (96.6% of input)**; cost 0 (self-hosted, priced at zero); about 1,800 prompt tokens per request (system text, view, task, 17 tool definitions); 32 s wall time.
  - **What the platform showed:** the request shape was right (the logging proxy confirmed it), tools and the check ran on the real guest, the prefix was stable enough for the provider's cache, and failures ended the turn with reasons and papercuts.
  - **What it did not show:** a model finishing a real task. The 1.5B model talks instead of acting.
- **Not done:** a run with a capable model. It needs either a re-download of `qwen2.5:7b` (about 4.7 GB from the Ollama registry, into the LaCie store) or an API key for a hosted model. Both are your call.

Piece 6 evidence (2026-10-17):
- **The console stays thin, as you asked:** the spawn, thread and check model, shown as it is, with plain lists and no graphs.
  - `/machines/{team}/{machine}/threads`: a form to start a thread (task, mode, working directory, an optional check); the machine's threads with state, mode and tokens, subagents marked; and the machine's task graph as a list with ready, blocked and claimed, plus Release for editors.
  - `/threads/{id}`: the journal, live over SSE (resumes after the last event by `Last-Event-ID`; streamed text is shown while it arrives and replaced by the stored step). Each tool call shows its state, with its output folded; a waiting call has Approve and Deny for editors, and a viewer is told it waits for an editor. Also checks, a subagent's pause, turn endings, mode switch and Cancel for editors, a message box while no turn is open, the parent link and the subagents list.
  - `/papercuts/{team}` (team members; in the nav): counts, last seen, reopenings, the last detail and thread; team admins resolve with a note.
  - The machine page links to its threads. Textareas now share the input styling.
- **Tests:**
  - 7 new Vitest tests (45 in all): the timeline from a journal (each call's states, including denied and uncertain); a subagent's pause, checks and stops; replays added once, in order; streamed text dropped when the step is stored; and the thread page with a fake EventSource: an editor approves, a viewer gets no buttons and no message box, and text streams.
  - 5 of 5 red proofs: the steer role, replay de-duplication, dropping streamed text, the denied state, and papercuts as a team section.
- **`scripts/smoke-threads.sh`: 36 of 36 on a real Firecracker host** (Dex, Postgres, `hearth-control`, the CLI, `hearth-testmodel` with 24 scripted replies). Covered on the real guest:
  - a thread on a stopped machine wakes it, runs `bash`, edits and reads a file, with one certificate per call naming it;
  - `ask` pauses an edit; the machine idle-stops while the thread waits; bob approves from the CLI and the call wakes the machine; a denied write is reported to the model and does not run;
  - `kill -9` of `hearth-control` in the middle of a command, then a restart: the call is uncertain, ran once, the model is told, and the thread carries on to its answer;
  - an SSE client resuming after seq 3 gets exactly the missing seqs, and `hearth thread attach` shows the whole history over AHP;
  - two threads use the task graph (#1 closed by the second thread, #2 then ready);
  - an `edit_file` matching twice and a lost SSH connection (the agent stops `ssh.socket` and `ssh.service`) become papercuts, none from the papercut tool;
  - the token budget stops a thread with its reason and no model call;
  - a subagent runs a command on the machine and the parent reads its answer;
  - 24 ledger rows for 24 requests, the script used up exactly, the provider key found on neither of the 2 machine disks scanned, and `thread.create`, `thread.message`, `tool.approve`, `tool.deny` and `machine.ssh` in the audit log.
- **`scripts/smoke-console.sh`: 4 of 4** (the existing flow plus the new thread test, at desktop and phone widths, axe on every page). Alice starts a thread in `ask` mode from the console; bob, an editor in his own browser, sees the waiting `bash` call, approves it, watches it wake the machine and run, and reads its output; alice's open page follows live. Screenshots are in `~/hearth-console-e2e/threads-2026-10-17` on the Mac.
- **Found while testing:**
  - The control plane's Origin guard rightly refused API calls from Playwright's request client; the test now calls from inside the page, as the console does.
  - Two bugs in the smoke script itself: a wait that read the state once, and a scripted expectation placed one reply too early.
  - The VM disk image had grown the Mac's free space down to 1.5 GiB. Deleting the VM's debug build cache (3.5 GB, regenerable), trimming and stopping the VM brought it back to 5.2 GiB.
- **Not covered by the smoke, and where it is covered instead:**
  - **Git work** (a subagent's worktree and branch, editing a file in a repository): the guest image has no git, so `tests/subagents.rs` covers it against a real sshd with real git.
  - **The 400-message prefix property:** `hearth-optchat`'s tests.
  - **Depth and concurrency limits:** `tests/subagents.rs`.
  - **An outside tool approved in the browser:** no outside tool exists yet, so the browser approves an `ask`-mode call instead; outside calls are covered by `tests/thread_tools.rs`.

Piece 5 evidence (2026-10-17):
- **Migration 0009, the task graph (T-D11):**
  - `machine_tasks`: title, detail, parent, status `open`/`done`/`dropped`, claim, note, which thread made and closed it.
  - `task_links` (blocked by) and `task_events` (created, claimed, released, closed).
  - Triggers keep it honest: identity and links never change, a closed task stays closed, nothing is deleted, events are append-only, and links and parents stay on one machine.
  - A blocker must be older than what it blocks (`CHECK (blocked_by < task_id)`), so the graph has no cycles by construction.
- **`tasks.rs`:**
  - Readiness is computed on read: open, every blocker closed, and not claimed by a thread that is `running` or `waiting_approval`. Any other claim is stale and may be taken over; the takeover is recorded.
  - `close` needs a note.
  - People see the graph at `GET …/machines/{m}/tasks[?all=true]` and `…/tasks/{id}` (viewer), and release a claim with `POST …/tasks/{id}/release` (new action `task.release`, editor; the authorization table now has 25 columns).
- **The five task tools** are inside tools: `task_add`, `task_claim` and `task_close` change things; `task_ready` and `task_show` do not.
- **Subagents (`threads/agents.rs`, T-D7):**
  - `spawn_agent(task, title?, worktree?, wait?)`, `agent_result(id, wait_secs?)`, `steer_agent`, `stop_agent`, `list_agents`. `id` may be the child's thread id or its title.
  - A child is a full thread: `parent_thread_id`, `depth`, the same person, the parent's model, and the parent's mode at that moment. No `verify` of its own.
  - Limits: four running per parent and two levels deep; a refusal goes back to the model as the tool result.
  - Tokens count against the thread and every ancestor (`add_usage`, child rows updated before any journal append, so it never waits while holding a machine counter). A run stops when any ancestor's budget is spent.
  - `wait` returns when the child's run ends or pauses for a person, after at most 10 minutes.
  - A child's paused call is also appended to the parent's journal (`agent.waiting`), and AHP shows it in the parent's active turn.
  - `steer_agent` works between the child's turns only; a busy child is refused.
  - **Worktree:** `<root>/<sha256(child id)[:24]>` on branch `hearth/agent-<key>`, from the parent's repository at `HEAD`, keeping the parent's subdirectory. It is idempotent, refuses a path inside the checkout, and checks that an existing directory is on this child's branch. `root` defaults to `$HOME/.hearth/worktrees`; tests set it.
- **Found while testing:** a subdirectory with nothing tracked does not exist in a fresh worktree, so the script now creates the child's working directory.
- **Tests, all passing:**
  - 3 task tests: readiness, blockers and parents, the people's view and history; a claim holding while its thread waits, refusing claim and close, the stale takeover, release by an editor only (a viewer gets 403, a second release 409); the database rules.
  - 6 subagent tests: report-back with inherited `ask` mode and audit; spending from the parent's budget (both stop); four at once, the fifth refused; two levels deep; approval in the parent, then stop, steer and wait by title; the worktree, outside a checkout, and inside the checkout.
- **13 of 13 red proofs:**
  - readiness;
  - a live claim holding;
  - closing another thread's live claim;
  - blockers older;
  - task identity fixed;
  - closed stays closed;
  - the depth limit;
  - the running limit;
  - tokens up the chain;
  - an ancestor's budget stopping the child;
  - the parent's approval notice;
  - mode inheritance;
  - the inside-the-checkout refusal.
  - Three tests were strengthened first, because the earlier versions would have passed those mutations: the budget test now has the child take a second step, the mode test uses the non-default `ask`, and the worktree test covers the refusal.
- **Workspace:** 521 passed, 0 failed (`--no-fail-fast`, `-j 2`); fmt and `clippy -D warnings` clean.
- **Not done here:**
  - Children are not stopped when their parent is cancelled; that takes `stop_agent`.
  - The worktree's branch-ownership check is not tested.
  - Removing worktrees is left to people; the agent can run `git worktree remove`.
  - Diff review of a child's branch comes with the Repos slice.

Piece 4 evidence (2026-10-17):
- **Migration 0008:**
  - `thread_events` gains `machine_id` and `machine_seq`; `machine_event_counters` holds one row per machine.
  - Existing events are numbered per machine in the order they were written.
  - Triggers keep the order honest: an event's number must be its machine's counter, stepped in the same transaction (unique per machine); the counter only steps by one and cannot be deleted.
  - Each journal append steps the counter, then inserts. The counter's row lock lasts until commit, so numbers become visible in order and a machine's events read back without gaps.
- **The AHP host (`ahp_host/`):** WebSocket at `/api/v1/teams/{team}/machines/{machine}/ahp` (T-D5 as refined above).
  - `initialize` picks the highest 1.x version offered, as written; anything else gets `-32005` with `supportedVersions` and the socket closes.
  - The subset: `ping`, `reconnect`, `listSessions` (with an offset cursor), `createSession`, `subscribe`, `unsubscribe` and `dispatchAction`. Other methods get `-32601`, and methods before `initialize` get `-32600`.
  - Accepted client actions: `chat/turnStarted` (the first one turns a created session into a thread with the client's id and turn id), `chat/turnCancelled` (only for the active turn), and `chat/toolCallConfirmed` (an approval must carry `confirmed`, a denial `reason`). Their echoes carry the client's `origin`; everything else is rejected with a reason.
  - `project.rs` turns journal events into chat actions: turn start, end, error and cancel; text parts; tool call start, ready, confirmed and complete; verify results. It adds `session/chatUpdated` whenever the chat's summary changes.
  - Both states are kept with the protocol's own reducers. In debug builds, an action the reducer does nothing with is an error, so tests catch projection mistakes.
  - Access is checked at the upgrade (viewer on the machine), on every dispatched action (the session is resolved again), and before every batch of new events.
- **The CLI:**
  - `hearth thread new|list|show|attach|send|calls|approve|deny|mode|budget|cancel`.
  - `attach` is an AHP client. With `--attach`, `send`, `approve` and `deny` subscribe first and then act, so everything the action causes is printed live, until the turn ends or waits for a decision.
  - The WebSocket dial, TLS included, is shared with `hearth proxy`.
  - Threads now report `team`, `machine` and `last_seq`.
- **Tests:**
  - 6 AHP tests over a real socket, all passing:
    - version negotiation and the pre-`initialize` rules;
    - a session created over AHP becoming a thread whose turn streams, with the echo, rising `serverSeq` and the fresh snapshot equal to the folded actions;
    - a confirmation flow: a viewer is refused with a reason, a malformed approval is refused, the approval runs the call once, and a late approval is refused;
    - deny and cancel: a denied call ends cancelled with no result, and a cancel naming the wrong turn is refused;
    - **reconnect from every `serverSeq` of a two-turn thread with an approval in it replays exactly the rest**, a late subscriber's snapshot is the folded history, and a client ahead of the host gets snapshots;
    - strangers refused at the upgrade (403), lost access closing the connection at the next event, and a signed-out client refused and disconnected.
  - Every envelope is read back through `ahp-types` and must serialize back unchanged.
  - A migration test for 0008: the backfill order and both trigger guards.
  - 3 CLI rendering tests.
- **11 of 11 red proofs:**
  - echo origin;
  - rejections reaching the client;
  - `confirmed` required on approvals;
  - replay strictly after `lastSeenServerSeq`;
  - the access re-check;
  - the session re-check;
  - 1.x-only negotiation;
  - a denied call getting no result. That needed a stronger test: the reference reducer accepts a result for a cancelled call without changing the state, so only the wire shows it;
  - created-session options;
  - the client's turn id;
  - the machine counter guard.
- **Workspace:** 512 passed, 0 failed (`--no-fail-fast`, `-j 2`); fmt and `clippy -D warnings` clean.
- **Found while testing:**
  - Linking all test binaries in parallel ran the 3.9 GiB VM out of memory (the linker got SIGKILL); `-j 2` fixes it.
  - The red-proof driver restores files on the Mac only: run `scripts/lima-dev.sh sync` before testing in the VM directly.
- **Not done here:**
  - No streamed text over AHP (above).
  - No `disposeSession`, `createChat` or `fetchTurns`.
  - Session-level `status` is not recomputed from the chat after the session snapshot.
  - The CLI has not been run against a live stack yet (the smoke in piece 6).
  - No AHP client other than ours has been tried (VS Code's agent host would be the real check).

Piece 3 evidence (2026-10-17):
- **Migration 0007:**
  - `threads.mode` now defaults to `auto`; `threads` gains `workdir` (an absolute path, default `/root`) and `verify`.
  - `thread_tool_calls`: a trigger lets the state only move forward (`proposed` → `pending_approval`, `running`, `failed` or `cancelled`; `pending_approval` → `approved`, `denied` or `cancelled`; `approved` → `running` or `cancelled`; `running` → `done`, `failed`, `uncertain` or `cancelled`). Only the state, the decision and the times may change, and rows cannot be deleted.
  - `papercuts`, plus `papercut_occurrences`, which is append-only.
- **The SSH runner (`sshexec.rs`):**
  - The control plane has one agent key, `state_dir/agent_ed25519`. Each machine call gets its own certificate through the path people use (`issue_agent_certificate`). Its key id names the thread and the call, it is recorded in `ssh_certificates`, and it is audited as `machine.ssh`.
  - The guest's host key is pinned, and `BatchMode` is on.
  - Commands run under `setsid -w`, which reports the process group. A timeout or a cancel kills the whole group over a second connection.
- **Tools (`tools.rs`):**
  - `bash`: 120 s timeout by default, 1,800 s at most. Output is capped at 30,000 characters (head and tail) with a note of what was cut.
  - `read_file` and `write_file`: 2 MiB limit; writes go to a temp file, then `mv`.
  - `edit_file`: exactly one match.
  - Also `zoom`, `date` and `papercut`.
  - Each tool is declared inside or outside, and changing or not.
- **The runner (`threads/`: `mod.rs` for requests, `run.rs` for the loop, `calls.rs` for tool calls, `journal.rs` for helpers):**
  - A run is rebuilt from its journal every step: the replies, the tool results and the failed checks become the model's messages after `[system][view + message]`.
  - Calls are worked through in order. In `auto`, inside calls run and outside calls pause. In `ask`, every changing call pauses; a `bash` command that only reads does not (T-D4, 2026-10-22). The mode is read at each call, so a change applies to the next one.
  - The pause, the `tool.pending` event and the thread's `waiting_approval` state commit in one transaction, so an approval cannot arrive before the pause is visible.
  - The first decision wins. An approved call runs exactly once. A denial goes back to the model as "Denied by <email>". A cancel ends a paused run.
  - A call that was running when its control plane stopped becomes `uncertain` and is not run again; the model is told to check the machine.
  - Every machine call opens the machine as the thread's starter, so their access is checked each time. A starter who lost access leaves the thread in `paused_access`, with no certificate issued. A message starts it again once access is back.
  - A running call holds the machine open and keeps it awake. Waiting for a person or a model does not, and the next call wakes the machine again (T-D9).
  - The `verify` loop (T-D13), with at most 40 model calls per run.
  - The memory gets the person's message, each tool step (arguments up to 300 characters, output up to 2,000) and the answer.
- **Recovery** now carries on the open run from its journal and the view it recorded, instead of starting it again. The piece 2 test was updated: there is no second `turn.started`, and the resumed request is still byte for byte the first one.
- **Papercuts captured automatically:** SSH or wake failures, `edit_file` with no match or several, output cut at the cap, denials, unknown tools, uncertain calls, model errors, compressor fallbacks and budget stops. The agent's own reports come through `papercut`.
- **HTTP:**
  - `GET …/threads/{id}/tool-calls`;
  - `POST …/tool-calls/{call}/approve` and `…/deny`;
  - `PATCH /api/v1/threads/{id}` with `mode` and/or `token_budget`;
  - `GET /api/v1/teams/{team}/papercuts?all=`;
  - `POST …/papercuts/{id}/resolve` with a note;
  - thread creation takes `mode`, `workdir` and `verify`.
  - New policy actions: `tool.approve`, `tool.deny`, `thread.mode` (editor), `papercut.view` (team member), `papercut.resolve` (team admin). The authorization table now has 24 columns.
- **14 tool tests**, against a real unprivileged OpenSSH server that trusts the harness CA, with the scripted model. All pass:
  - auto runs bash, edit and read on the machine, with one certificate per call naming it;
  - an outside call waits for an editor (a viewer gets 403), runs once, and a second approval gets 409;
  - deny;
  - ask pauses writes but not reads, and mode switching;
  - a timeout kills the group, background job included;
  - a cancel kills a running command;
  - a cancel ends a pause;
  - a call cut short by a restart is uncertain and ran once;
  - lost access pauses the thread;
  - papercuts are counted, resolved by an admin (a member gets 403), and reopened;
  - the verify loop passes after a fix, and fails after three tries;
  - unknown tools;
  - bad definitions;
  - only a running call keeps the machine awake.
- **14 of 14 red proofs:**
  - outside calls pausing in `auto`;
  - `ask` pausing changes;
  - the first decision winning;
  - the group kill (both the timeout and the cancel test fail);
  - never re-running an uncertain call;
  - lost access pausing the thread;
  - papercut deduplication;
  - reopening;
  - the output cap;
  - verify before completing;
  - commands starting in the workdir;
  - each certificate naming its call;
  - mode validation;
  - a running call holding the machine awake. This one needed a stronger test: the first version backdated before the command reached the machine, so the mutation passed.
- **Workspace:** 502 passed, 0 failed (`--no-fail-fast`); fmt and `clippy -D warnings` clean.
- **Found while testing:**
  - `cargo test --workspace` stops at the first failing binary, so totals only count with `--no-fail-fast`.
  - The VM's Postgres was upgraded by unattended-upgrades (16.15) and restarted during one run.
  - `DROP DATABASE … WITH (FORCE)` in the test helper was refused now and then, for a server process the test role may neither end nor see (its details read as NULL; likely autovacuum, not confirmed). The helper now waits for it and logs it.
  - `scripts/lima-dev.sh sync` failed on a tracked file deleted in the working tree; it now skips those.
- **Not done here:**
  - There is no separate `tool.exec` audit action: machine calls are audited through their certificate (`machine.ssh`, naming thread and call), and the journal holds the arguments.
  - SSH latency per call is not measured yet (the smoke in piece 6), and there is no ControlMaster reuse.
  - No real guest has run a tool yet; that is the live smoke.
  - Egress settings are not built (the accepted risk in T-D4).
  - A model reply with tool arguments that are not JSON is handled but not tested: the scripted server always sends JSON.

Piece 2 evidence (2026-10-17):
- Migration 0006:
  - `threads`;
  - `thread_events`: the journal, append-only, with seq dense from 1 enforced by a trigger;
  - `thread_memory_log` and `thread_memory_nodes`: append-only;
  - `thread_memory_view`: the stored view;
  - `model_calls`: the ledger, written before each call and finished once, both enforced by a trigger.
  - Threads keep their machine's id without a foreign key, so their history outlives the machine.
- `models.rs`: `[[models]]` in the control plane's config (`anthropic`, `openai-compatible`, `openai-responses`), keys read from files, prices per million tokens. Usage is normalized: Anthropic reports cached input apart, OpenAI includes it. The cost is in micro-dollars, and a budget counts every input token, cached or not, plus output.
- `memory.rs`: the OptChat store. It loads with `Tree::restore` (never re-folds), loads message text only for leaves still to summarize, and stores nodes insert-only.
- `threads.rs`, chat only:
  - a message claims the thread (refused while a run is going or the budget is spent) and starts a run;
  - the run waits until every view line has a summary and no batch is half done, so the view is complete and in budget. Compressor calls are in the ledger and count against the budget; 10 failures leave the fixed cut;
  - it sends `[system + view doc][view + message]` and streams the text to subscribers;
  - the answer, the ledger row, the tokens, the memory entries, `turn.completed` and the lease release commit in one transaction, so a crash never answers twice;
  - cancel, the budget stop (raised again with `PATCH`), and failures all record the person's message in memory.
  - A run holds a lease renewed every third of its length. Recovery takes over only expired leases, marks the dead attempt's ledger row `abandoned`, and runs the message again; `main.rs` checks every half lease.
- HTTP:
  - `GET`/`POST /api/v1/teams/{team}/machines/{machine}/threads`;
  - `GET`/`PATCH /api/v1/threads/{id}`;
  - `POST …/messages` and `…/cancel`;
  - `GET …/events`: SSE that replays from `after` or `Last-Event-ID`, then goes live; stored events carry their seq as the SSE id, `delta` events stream text, and `resync` tells a client that fell behind to reconnect;
  - `GET …/model-calls`.
  - New policy actions: `thread.view` needs viewer; `thread.create`, `thread.message` and `thread.cancel` need editor. All are in the authorization table test and audited.
- 9 thread tests (scripted models), all passing:
  - streaming plus a dense journal, with a priced ledger row (1,500 micro-dollars, checked by hand);
  - memory carrying between turns, with a long message summarized by the compressor model;
  - a failing compressor leaving the fixed cut after 10 tries;
  - cancel by a person, recorded as theirs;
  - budget stop and raise;
  - recovery after a crash: resumed once, the same request bytes sent again, `abandoned` then `ok` in the ledger;
  - viewers versus editors;
  - no model configured;
  - append-only and dense guards in SQL.
- 10 of 10 red proofs: cancel, budget stop, lease expiry before takeover, abandoning dead attempts, waiting for summaries, ten tries before the cut, streamed text reaching clients, steering needing editor, the dense journal, the finish-once ledger. Workspace: 488 passed, 0 failed; fmt and clippy clean.
- **Live, in the VM:** `dev-stack.sh` with a real host and `hearth-testmodel` running as a process.
  - A thread over curl streamed 4 text pieces and journaled `thread.created … turn.completed`.
  - `kill -9` of `hearth-control` in the middle of a slow turn, then a restart: the control log says "resumed 1 thread run(s)", the journal shows `turn.resumed`, then the answer and `turn.completed`.
  - The ledger shows `ok`, `abandoned`, `ok`; the thread ended idle at 144 tokens.
- Found while testing: the lifted client requires idempotency keys of the form `session:turn`; Hearth now uses `thread-<id>:<call>`.
- **Not done here:** summaries are built when the next turn starts, not in the background after a turn, so a long message delays the next answer. No retries on 429 or 5xx: a failed turn is recorded, and the person sends again. Tools, approvals and AHP come in pieces 3 and 4.

Piece 1 evidence (2026-10-17):
- `crates/hearth-optchat`: the Company OS Rust core (`main` `5da7e66ce`), pure, no dependencies. Before changing it, the unchanged copy passed its own 14 tests here, both fixture replays included.
- The four changes:
  - **persisted view:** `Tree::state()` / `Tree::restore()`. `restore` checks that the stored lines tile the log and that every merged line has its node;
  - **waiting for summaries:** an unbuilt line counts as the reference's placeholder, and `render()` refuses while one is in the view. After `FALLBACK_AFTER_FAILURES` (10) compressor failures, `give_up()` resolves the node with its deterministic cut. Nothing is dropped from a rendered view;
  - **our own prompts** in `src/prompts.rs`, written for a coding agent on a machine. The scale line is exactly 512 bytes, as before;
  - **a `tool` kind.**
- Also: retention and moderation hiding were removed, and timestamps are unix seconds instead of `chrono`.
- The gate: the reference fixture is copied unchanged (a test checks its SHA-256 against Company OS's), and both replays pass: 5 ranking cases and the 95-step scenario. Every step that can render renders exactly the counted bytes.
- 19 tests. Two numbers from them:
  - **re-folding from message 0:** in 7 of 40 threads where summaries arrived late, re-folding gave a different view than the live one. Restoring gave the identical view, and the thread carried on identically;
  - **a 600-message thread** under the default 128,000-byte budget: 3 batch reductions, and 596 steps that only appended, each view starting byte for byte with the previous one; all 600 turns had to wait for their new line's summary.
- 9 of 9 red proofs: restore re-folding, render showing unbuilt lines (it fails both the prefix test and the unit test), a batch starting before every line is built, the tool kind, the two restore checks, the tie rule, and an edited fixture.
- The tie rule needed a new test. The reference fixture pins only a near-tie, so flipping "strictly greater" to "greater or equal" passed it; a new exact-tie case (7 messages, two pairs both due 2) now fails that mutation.
- Workspace: 479 passed, 0 failed; fmt and clippy clean.
- Not done here: the Postgres store, the compressor calls and the wait deadline belong to piece 2. The prompts' summary quality is unmeasured (see Risks).

Piece 0 evidence (2026-10-17):
- The agent chain is in `crates/agent/` (core, tools, tools-macros, transport, provider-http, context, and runtime, which the transport tests need), taken with `git archive` from Company OS `main` `5da7e66ce`. Names changed to `hearth-agent-*`; reqwest moved to the workspace's rustls 0.13 (the lockfile has one reqwest and no OpenSSL or aws-lc); code mode, the web-search wire and the browser/WASI transports were left out. Provenance, the nanocodex headers and both licences are recorded in `crates/agent/PROVENANCE.md`.
- Three changes to lifted code for the VM's newer clippy, behaviour unchanged: a `?` in `context/src/deferred.rs`, a match guard in `runtime/src/diagnostics.rs`, an explicit allow on an eight-argument constructor in `runtime/src/resume.rs`; plus a struct literal and a type alias in two lifted tests.
- `crates/hearth-testmodel`: a scripted model server (OpenAI chat completions and Anthropic Messages, streaming and not), replies from a script, every request recorded; a request past the script or without its expected text gets an HTTP 400 naming the problem. A `hearth-testmodel` binary serves a JSON script for smoke tests and can append requests to a JSONL file.
- Tests: the lifted crates' own 354 pass (1 ignored upstream); 5 wire tests drive the lifted Anthropic and OpenAI-compatible clients against the server (text, two tool calls with split arguments, usage including cache reads and writes, errors, truncation); 2 run the whole agent loop over HTTP with a real tool and an in-memory tool journal, on both wire formats. The workspace: 460 passed, 0 failed; fmt and clippy clean.
- 5 of 5 red proofs: a request past the script, the expected-text check, refused requests recorded without a reply, cache reads on each wire.
- Found: the lifted loop refuses to run tools without a durable `ToolExecutionJournal`. That is the seam T-D4 implements on Postgres in piece 3; the tests supply an in-memory one. This refines DESIGN.md D5 (the agent), D6 (journal) and D7 (recursion) for the first agent slice. It builds on slice 2 (control plane, commit `1683653`) and the console (`51b2a26`).

## Goal

A person starts a thread on one of their machines from the CLI or the browser and gives it a task. The built-in agent works on it inside the machine: it runs commands, reads and edits files, and can hand parts to subagents in their own git worktrees. The thread lives in the control plane, so it keeps going after the person closes their laptop. While the thread waits (on the model, on an approval, on the person) the machine may stop; the next tool call wakes it. Anyone with access can attach from another device and see the whole history. No provider key ever reaches a machine, and every model call is metered.

**Done means:** `scripts/smoke-threads.sh` passes in the dev VM against Dex, Postgres, `hearth-control` and a real Firecracker host, with a scripted model server (so every run is the same) and, separately, one live run against a real provider or a self-hosted model:
- alice starts a thread on a **stopped** machine; it wakes the machine, runs `bash`, and edits a file in a repo;
- in the default mode the agent's commands and edits run without pausing. A tool marked outside (a test fixture; the real ones come with Repos) pauses: bob, attached from a browser, sees the pending call and approves it, and it runs. In `ask` mode an edit pauses too. A denied call is reported to the model and does not run;
- alice's client disconnects; the thread waits for approval; the machine idle-stops; after approval the next tool call wakes it;
- `hearth-control` is killed in the middle of a tool call and restarted: the call is marked **uncertain**, is not run again, and the model is told so; the thread continues;
- a client reconnects with its last sequence number and receives exactly the events it missed; its rebuilt history equals the stored journal;
- a subagent works in its own worktree and commits on its own branch; the parent reads its result; the depth and concurrency limits refuse a third level and a fifth child;
- a thread adds two tasks, one blocking the other. A second thread on the same machine sees only the unblocked one as ready, claims it and closes it; the other becomes ready. The graph outlives both threads;
- a forced SSH failure and an `edit_file` with two matches show up as papercuts with their counts, without the agent calling `papercut`;
- a scripted 400-message thread keeps OptChat's view under 128,000 bytes, and between batch reductions every request starts with the byte-identical prefix of the one before;
- every model call has a ledger row; a thread over its token budget stops with a clear message;
- `grep` over the machine's disk finds no provider key;
- every step leaves an audit row.

## Scope

In:
- the thread journal, scheduler and recovery in `hearth-control`;
- the built-in agent on the lifted Company OS agent chain;
- OptChat memory for threads (the Rust core, changed as below);
- tools that run inside the machine: `bash`, `read_file`, `write_file`, `edit_file`, plus OptChat's `zoom` and `date`;
- approvals (the pause-and-continue pattern), the per-thread mode, and tools declared inside or outside the machine;
- a task graph per machine, as agent tools (T-D11);
- papercuts: an agent tool and automatic capture of platform friction (T-D12);
- subagents as child threads, optionally in git worktrees;
- a model client in the control plane with a ledger and per-thread budgets;
- an AHP host subset for clients; `hearth thread …` in the CLI; a Threads page in the console.

Out (later):
- Claude Code and Codex inside machines, the keyless gateway and the vsock token helper (the next slice, see T-D1);
- team and user budgets beyond a per-thread cap (with the gateway);
- agent profiles as Lisp-kernel data and approved self-updates (Bots/Orbs slice; this slice only records a profile digest per thread);
- children on cloned machines, fork-from-step, fan-out with a winner (Orbs slice);
- repos from forges, credential helpers (Repos slice). In this slice the agent works in whatever is already on the machine;
- per-machine egress settings (with host networking);
- learning skills from a repo's history (see "After this slice").

## Decisions

**T-D1 (needs your OK). Threads come before the keyless gateway.** Today's roadmap has keyless models (slice 3) before threads (slice 4). Swap them.
- The built-in agent calls models **from the control plane**, so it needs no gateway, no vsock helper and no key on the machine. A small model client with a ledger is enough.
- The gateway is then built for the in-machine CLIs (Claude Code, Codex) on the same ledger table, in the next slice.
- This puts the differentiating piece first. *Alternative:* keep the order; threads wait for the gateway, which is mostly plumbing for tools we did not write.

**T-D2 (needs your OK). Tools run over SSH with a control-plane certificate, not through a new exec daemon.**
- For each tool call the control plane mints itself a five-minute certificate for the machine's principal (`m-<id>`), with key id `thread:<id>:call:<n>`, and runs the command over SSH through the same path people use: wake if stopped, pinned host key, audit row.
- `bash` runs as `setsid sh -c '<command>'` in the thread's working directory, with a timeout. The first output line carries the process group id, so a cancel or timeout kills the whole group with a second call. Output is capped (head and tail, 30,000 characters) the way OptChat caps messages.
- File tools are small commands over the same channel: `read_file` streams the file, `write_file` writes from stdin to a temporary file and renames it, `edit_file` replaces one exact match and refuses zero or several.
- Why: it reuses code that is already tested and red-proven (CA, minting, wake, host-key pinning, audit) and needs nothing new in the guest image.
- *Alternative:* the Company OS exec daemon. The survey found it does not fit as it is: plain TCP rather than vsock, no streaming, no cancel call (timeout only), one exec at a time, programs only as uploaded digest-pinned artifacts, and grants that carry Company OS fields and pull in tree-sitter. A vsock daemon can come later if SSH latency or PTY needs demand it.

**T-D3 (needs your OK). OptChat: port the Rust core, changed in four ways, and gate it on the reference fixture.**
- Start from `src/company_os/chat_memory.rs` (pure, about 900 lines of core; imports only `std` and `chrono`). Leave `chat_memory_store.rs` (tenancy, row-level security, Company OS tables).
- **Persist the view.** Store the view's parts and its batch target with the thread, the way the JavaScript reference does, instead of re-folding from message 0 on every load. Otherwise the prompt prefix is stable only while no new summary lands between turns.
- **Wait for summaries.** A turn waits until every line in its view is built (with a deadline). Rendering an unbuilt line as a cut of its message, as the Rust port does now, changes that line's bytes when the summary arrives and breaks the cache. After repeated compressor failures the line becomes the deterministic fallback cut, which never changes again.
- **Our own prompts.** `prompts.mjs` is adapted from Victor Taelin's OptChat gist, which has no recorded licence; Hearth is OSS. Write new compressor prompts. The fixture checks ranking, batching, byte counts and views, not prompt text, so this does not affect the gate.
- **A `tool` kind.** The Rust core knows only `user` and `talk`. Add `tool` (the call and its capped result), which the contract already lists.
- **Gate:** copy `docs/company-os/optchat.v1.conformance.json` and its two replays (`ranking_matches_the_reference_fixture`, `the_view_replays_the_reference_scenario`). The port is not done until both pass unchanged.
- **Request shape:** `[system] [view + the new user message] [this run's steps]`, where a run is one task message and the model calls and tool calls that answer it. The run's messages enter the log when the run ends. The ledger's cache-read tokens then measure whether the cache really hits, which Company OS never measured.

**T-D4 (revised and approved 2026-10-17). Work inside the machine runs; anything that leaves it asks first.** Approvals still pause the thread (the pi-durable pattern). What changed is which calls pause by default.
- Every tool is declared **inside** or **outside**.
  - *Inside*: the effect stays on the thread's machine or in Hearth's own records of the thread. This covers `bash`, `read_file`, `write_file`, `edit_file`, `zoom`, `date`, the task tools (T-D11), `papercut` (T-D12) and subagents on the same machine (T-D7).
  - *Outside*: the effect leaves the machine through something Hearth holds or pays for. Examples: pushing or opening a pull request with a forge credential, sending a message, spending past the thread's budget, starting a clone. These arrive with the Repos and Orbs slices; none exists in this slice, so the tests register one to prove the rule.
- Each thread has a mode:
  - **`auto`** (the default until 2026-10-22, see below): inside calls run without asking and are recorded; outside calls pause for approval.
  - **`ask`**: every call that changes something pauses. Reads, `zoom`, `date`, `task_ready` and `task_show` never do. Since 2026-10-22 neither do `task_add`, `task_claim` and `task_close`, which write only the machine's task graph ([tasks surface](tasks-surface.md) TS-D8), nor a `bash` command that only reads.
    - **A `bash` command that only reads runs too (2026-10-22, owner: "do what labs do").** `ls`, `cat src/main.rs`, `rg -n x crates` or `cd src && ls` run without waiting, as Claude Code runs its read-only commands in every mode.
    - **The check is `read_only::command`.** A command counts as read-only only if it is plain words joined by `&&`, `||`, `;` or `|`, and every program in it is on a list of programs that only read, with their writing options refused. The parser follows Codex's last word-only check, and the programs follow its last known-safe list (deleted from Codex on 2026-08-19), plus four from Claude Code's documented set.
    - **Anything it cannot prove still pauses.** That covers redirections, substitutions, variables, globs, assignments, backgrounding and unknown programs.
    - **`git` always pauses.** Repository configuration can make even `git status` run a program, which is why Codex dropped it.
    - **It runs with only the system's programs (2026-10-23, owner).** A command run unasked because it reads starts through `/usr/bin/env -i` with `PATH=/run/current-system/sw/bin:/usr/bin:/bin`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG=C.UTF-8` and `TERM=dumb` only. So a project's `node_modules/.bin`, or anything else earlier on the session's `PATH`, cannot stand in for `ls` or `cat`, and no variable such as `LD_PRELOAD` reaches it. A command a person approved runs as the session does.
    - **Prototype repair:** `lsp_find`, `lsp_rename` and `debug` pause because starting their programs may execute project code. None is replayed after interruption. Linux regressions are present but unexecuted for this repair candidate.
  - Only a person with `editor` on the machine changes the mode; the agent cannot.
  - **New default, 2026-10-22 (owner).** A thread a person starts, through the API, the console or the CLI, now starts in `ask`. Switching it to `auto` stays one step and is journaled as `thread.mode`. Routines, loops and teammates keep their own mode, `auto` by default, since nobody is there to approve their calls. Successors and subagents take their thread's mode. Why: a new thread has no established trust, so `auto` should be a visible choice, not the starting state. The `threads.mode` column default is still `auto`, but every insert names the mode, so it is never used.
  - **Authority refinement, 2026-11-05.** New routines default to `ask`, including teammate routines. A schedule is bound to the exact session that created or last reauthorized it. An ended session stops admission for the firing and its derived subagents, successors and delegated teammate threads, and pauses the schedule; existing unbound schedules are paused by migration and require explicit reauthorization.
- Why the default changed:
  - The machine is the boundary. It holds no provider keys and no forge credentials (DESIGN D8, D9), and its disk can be cloned or snapshotted before risky work.
  - Asking before every command is the friction that makes people approve without reading, and makes the agent work against the grain.
  - What needs a person is what leaves the machine.
- What `auto` does not stop: `bash` can reach the network, so an agent misled by a prompt injection could send what is on the machine (the code, its data) elsewhere. (Since 2026-10-20 the host's per-machine filter drops what a machine forwards and every connection it starts, in `crates/hearth-host/src/host/network.rs`, so this holds only where that filter is off. It is not yet checked on a real host.) The responses:
  - no credentials on machines;
  - every command journaled and audited;
  - `ask` available per thread;
  - a per-machine egress setting (`open` by default, `restricted` to an allowlist, or `none`) for locked-down work. That setting comes with host networking, not in this slice. Locking down is opt-in, not the default.
- A paused call is stored as `pending_approval`; the scheduler ends the model loop there and the thread waits, holding no machine and no process. When a person approves (console button, `hearth thread approve`, or AHP `chat/toolCallConfirmed`), the stored call runs exactly once and the loop continues. A denial is returned to the model as the tool result.
- Approvers must be the thread's starter and still have `editor` on the machine (R2, 2026-10-18). The first decision wins; later ones are refused. Messaging, mode and budget changes have the same starter requirement; other authorized editors can read and cancel. This supersedes earlier editor-only steering evidence in this document; updated real-stack smokes remain pending.
- A call that was **running** when the control plane stopped becomes **uncertain**: it is never re-run, and the model is told the result is unknown and should check the machine's state. (The lifted chain's `ToolExecutionJournal` has exactly this `admit → Execute | Replay | ReconciliationRequired` seam; Hearth implements it on Postgres.)
- A thread acts **as the person who started it**. Every tool call re-checks that they still have `editor` on the machine; if not, the thread pauses with that reason.

**T-D5 (approved; refined in piece 4, below). Clients speak a small AHP host subset that Hearth implements itself.**
- The recorded Rust crates (`ahp`, `ahp-types`, `ahp-ws` 1.0.0) are client-side: wire types and reducers, no server, sequencing or subscriptions. The host side is ours: `initialize`, `listSessions`, `createSession`, `subscribe` (snapshot), `dispatchAction` (send a message, cancel, confirm or deny a tool call), and notifications carrying `serverSeq`. A reconnect replays from the client's last sequence number, straight from the journal.
- Use `ahp-types` for the wire types if its licence and state check out at step 4; otherwise our own serde types. Everything AHP lives in one module, because the spec is two weeks old with many open issues.
- Same authentication as the rest of the API: the CLI's bearer token, or the browser cookie with the Origin check on the WebSocket upgrade.
- *Alternative:* our own JSON-over-WebSocket protocol now, AHP later. Cheaper today, but Claude Code and Codex will come through an AHP host anyway.
- **Refined in piece 4:**
  - **One host per machine.** The endpoint is `/api/v1/teams/{team}/machines/{machine}/ahp`. Each thread is a session with one chat (`ahp-session:/<thread>`, `ahp-chat:/<thread>`).
  - **`serverSeq` from the journal.** AHP orders everything a host sends with one rising number across all channels; the journal's seq counts per thread. Migration 0008 numbers a machine's events densely in commit order: the counter row is updated in the same transaction and stays locked until commit. The actions of machine event `m` are `m << 16 | i`, so snapshots, live actions and a reconnect's replay all come from Postgres and agree.
  - **The reference reducers, not a copy of their rules.** `ahp-types` 1.0.0 checked out (MIT, Microsoft, serde only, both directions), and the host also uses the `ahp` crate's reducers (MIT; adds jiff and tracing) to keep each chat's state. A snapshot is therefore exactly what a client computes from the actions. Both are pinned with `=1.0.0`.
  - **No streamed text over AHP yet.** A model step arrives whole once stored; streamed deltas are not in the journal, so they cannot be replayed. The console streams over SSE.
  - **Choices where the specification is silent:** a session created over AHP is `ready` at once and becomes a thread with its first message. Its options come from `_meta.hearth` (`mode`, `verify`, `model`, `title`, `token_budget`) and its working directory from `workingDirectories`. A rejection carries the current `serverSeq` and goes only to the client that sent the action.

**T-D6. Lift the agent chain as copies with provenance, and prune.**
- Copy `hsm-agent-core`, `-tools`, `-transport`, `-provider-http` and `-context` (about 21,000 lines; none depends on the Company OS crate, Postgres or tenancy) into `crates/agent/` as `hearth-agent-*`.
- Several files derive from nanocodex (`MIT OR Apache-2.0`); keep their provenance headers and add its licence files.
- Drop what the slice does not use: `code_mode`, the web-search wire, the wasm and WASI transports. Leave `hsm-agent-cli` (its ACP server is agent-side, and it carries Company OS scopes) and `company-os-run-capability` (Company OS claims, tree-sitter).
- `hsm-agent-runtime` (session kernel with `rewind`/`fork_at`) waits for the Orbs slice.

**T-D7. Subagents are child threads on the same machine, optionally in a git worktree.**
- Tools for the agent: `spawn_agent(task, worktree)`, `agent_result(id)`, `steer_agent(id, message)`, `stop_agent(id)`, `list_agents()` (from companyos-durable's design).
- A child is a full thread with its own journal and memory, `parent_thread_id` and `depth`. Limits: four children running at once per parent, depth two, and children's tokens count against the parent's budget. Children inherit the parent's mode; their approvals show in both threads.
- **Worktree** (logic of `subagent-worktrees.mjs`): path `/root/.hearth/worktrees/<sha256(child id)[:24]>`, branch `hearth/agent-<key>`, created with `git worktree add -b … HEAD`; idempotent; refuses a path inside the checkout; checks the branch belongs to this child. The child's working directory is the worktree.
- **Steering a working child:** proposed in T-D18 (needs your OK). Today `steer_agent` refuses while the child's run is open.

**T-D8. Models are configured in the control plane; the ledger starts now.**
- `[[models]]` in `hearth-control.toml`: name, kind (`anthropic`, `openai-responses`, `openai-compatible`), base URL, key file (mode 0600, like the OIDC client secret), price table. A self-hosted model (vLLM, llama.cpp, Ollama) is `openai-compatible` with no key.
- `model_calls` gets one row per call: thread, person, machine, model, input, output, cache-read and cache-write tokens as the provider reports them, cost, latency, outcome. Budgets in this slice are a per-thread token cap only.
- API keys or self-hosted models only. No subscription logins (DESIGN D8 policy line).

**T-D9. Waking and idling.**
- Before every tool call the scheduler calls the same `ensure_running` the tunnel uses.
- A thread keeps its machine awake only while a tool call is running. Waiting on the model, an approval or a person does not count, so the idle sweep may stop the machine.

**T-D10. One runner per thread, recovery on start.**
- A thread is executed under a row lease, so a restarted (or, later, a second) control plane never runs it twice.
- On start: a model call in flight is issued again (both attempts are in the ledger); a tool call in flight becomes uncertain (T-D4); a thread waiting on approval or a person simply keeps waiting.

**T-D11 (approved). A task graph per machine, as agent tools: progress kept outside the context window.** It takes the shape of Beads but is built in.
- **Data, not an orchestrator.** The graph answers "what can be worked on now" and records what was done. Nothing schedules agents from it: no runner walks the edges, no fan-out, no retries. An agent reads it, does one unit, writes the result back. Children (T-D7) start only when an agent calls `spawn_agent`. The deterministic stages (the `verify` check, approvals, accounting) belong to the platform (T-D4, T-D13), not to the graph.
- **Scope:** one graph per machine, because a machine is where a project lives.
  - Every thread on the machine sees it, subagents included, and so does everyone with `viewer` access.
  - Tasks outlive the threads that made them, so a fresh thread picks up where the last one left off.
- **Tools** (all *inside*):
  - `task_add(title, detail?, blocked_by?, parent?)`;
  - `task_ready()`: open tasks whose blockers are all closed, oldest first, that are unclaimed or claimed by this thread;
  - `task_claim(id)`;
  - `task_close(id, outcome, note)`, where outcome is `done` or `dropped` and the note says what verified it;
  - `task_show(id)`.
  - Links are `blocks` and `parent` only.
- **Readiness is computed when read**, from the links, never stored. Beads 1.3.1 fixed a bug where a stored "blocked" flag hid ready work.
- **Claims:** a claim belongs to a thread until it closes the task or a person releases it. A claim held by a stopped or failed thread is shown as stale, and another thread may take it over. `task_claim` refuses a task held by a running thread and names that thread.
- **History:** `task_events` is append-only (created, claimed, released, closed), so the console can show progress.
- **Not adopted:**
  - Beads itself: its storage is Dolt only, it has 1,051 open issues, and an open P0 concerns synced configuration redirecting credentials.
  - The governance Company OS built around it: 17 scripts and a 161-line operations doc.
  - Teams that use `bd` in their repos can still install it on their machines; there it is just a program.

**T-D12 (approved). Papercuts: friction is recorded without the agent having to remember to.** The point is a list of surfaces to sand down (the image, a tool, the docs), not more prompt rules.
- **The agent's tool:** `papercut(summary, category, detail?)` (*inside*), for what it notices: misleading docs, a confusing error, a missing tool. Categories are `tool`, `environment`, `docs`, `access`, `model` and `other`.
- **Automatic capture** costs the model nothing. It comes from what the control plane already sees:
  - a tool runner failure (SSH, waking the machine, a timeout);
  - a refused or denied call;
  - `edit_file` matching zero or several places;
  - output cut at the cap;
  - a model error;
  - a compressor fallback;
  - a budget stop;
  - a call left uncertain by a restart.
  - A command that merely fails is not captured: a failing test is work, not friction.
- **Storage** is per team:
  - `papercuts`: deduplicated by kind and normalized summary, with a count and when it was last seen;
  - `papercut_occurrences`: append-only, linked to the thread, journal seq and machine.
  - Detail is capped at 2,000 characters and holds the error line, never the tool's output.
- **Resolution:** a team admin resolves a papercut with a note on the fix; a recurrence afterwards reopens it. The console inbox comes in piece 6.
- Adapted from Company OS's papercut ledger (`docs/company-os/PAPERCUTS.md`): the contract, not the code.

**T-D13 (added in piece 3). The spawn payload is the agent's definition; the platform enforces the rest.**
- One API call starts an agent. `POST …/threads` takes `message`, and optionally `title`, `model`, `token_budget`, `mode`, `workdir` and `verify`. Nothing else defines it: there are no agent YAML files.
- **Instructions** are the project's own: the system prompt says where commands start and to read `AGENTS.md` there if it exists. Hearth adds no rules file of its own, and keeps its fixed prompt short; its digest is the thread's profile.
- **What "done" means** is a command, not prose. With `verify` set, the agent's answer is not final until Hearth runs that command in the working directory. A failure goes back to the model as a short correction with the output (at most 4,000 characters). After three failures the run fails.
- **Constraints** live in the platform, not in a prompt: permissions and approvals (T-D4), the token budget, the per-call certificate, and the machine image for tools and environment.
- **Later profiles stay thin.** When the Bots and Orbs slices add saved agent profiles, a profile is a stored spawn payload (model, tools on offer, budget, mode, verify, workdir), regenerable and disposable, not a rules language. This holds for profiles written in the Lisp kernel too.
- **The tool surface stays small.** The agent gets a shell and files on a real machine, plus the memory, task and papercut tools. Hearth does not grow one custom tool per service. When the agent later needs structured access to data or APIs, that goes through one typed interface the control plane validates, authorizes and compiles, never free-form text-to-SQL.

**T-D14 (added in piece 7, at your request). What a thread changed, and the worktrees, as data over paths Hearth already has.**
- **Snapshots in the journal.** A `changes.snapshot` is a fixed, read-only git script run in the thread's working directory. It records the branch, HEAD, a base, the commits since the base (at most 50), `git status` (at most 500 lines) and the diff from the base, cut at 200 KB.
  - The base is the starting commit of a subagent's worktree, or the upstream branch if one is set.
  - It is taken at the end of every run that used the machine (as the thread's starter, inside the turn), and when an editor presses Refresh (as that editor, with new action `thread.changes`).
  - Viewers read snapshots from the journal: looking never opens SSH on their behalf or wakes a stopped machine.
- **Worktrees as records** (`machine_worktrees`, migration 0010): repository, path, branch and starting commit, written when `spawn_agent` makes one. Editors remove one with git, as themselves (new action `worktree.remove`).
  - Not while its thread works.
  - Uncommitted changes are discarded only on a second, explicit confirmation (`force`).
  - The branch and its commits stay. The removal is recorded once (who, and whether forced) and audited.
- **The console stays calm**, after your note on keeping internal tool noise off the surface. Finished tool calls fold into one line per run ("3 tool calls: bash ×2, edit_file"); a call that waits, is approved or runs stays in view. The Changes panel and the Worktrees list are plain views.
- **Not here:** pushing a branch or opening a pull request (the Repos slice). Routines came next, as piece 8 (T-D16).

**T-D15 (added after the live run, at your request). Prompt caching on OpenAI-compatible routes.**
- **What is sent.** Claude models reached through an OpenAI-compatible route (OpenRouter's `anthropic/…`) get the pair the `anthropic` kind already sends:
  - a breakpoint on the system prompt (tools render before it, so both are cached);
  - the top-level `cache_control`, which follows the conversation's tail on every call.
  - That is two of Anthropic's four breakpoints, with the 5-minute lifetime. The 1-hour one is not used, since its writes cost twice the input price.
- **When.** On by default for the `anthropic` kind and for OpenAI-compatible models whose id names Claude. Off for other models, which cache on their own (Ollama read 96.6% without markers). `prompt_cache = true` or `false` on a model overrides the default.
- **Accounting.** Cache writes are read where OpenRouter reports them, so the ledger prices reads and writes separately. A budget still counts every input token, cached or not.
- **Why it matters:** the memory design (T-D3) keeps the prefix byte-stable precisely so that it can be cached. Without the markers, the live run read nothing.

**T-D16 (piece 8, from your note on persistent teammates). Routines: scheduled prompts, not a workflow engine.**
- **A routine is a stored spawn payload plus a schedule.** The payload is what `POST …/threads` takes (T-D13): message, model, mode, workdir, verify, token budget. The schedule is a five-field cron expression (or `@daily` and the like) in an IANA time zone, UTC by default. There are no steps, branches or graphs. A routine that needs stages writes them as tasks (T-D11) or runs `verify`.
- **Each firing starts a fresh thread** through the same `create` a person's request goes through, titled with the routine's name and the local time. Nothing carries over in the context window; what lasts lives on the machine, in the repository and in the task graph.
- **It runs as a person:** whoever last created, changed or resumed it (shown as "runs as"). Their access is checked at every firing, as for any thread. If they can no longer start threads on the machine, or the payload stopped being valid (a model removed from the config), the routine pauses and says why. "Run now" runs as the person who pressed it.
- **No pile-ups.** A firing while the routine's last thread still works (running, or waiting for an approval or budget) is recorded as skipped, never queued. "Run now" is refused then.
- **Missed times fire once.** If the control plane was down, a due routine fires once, late, and the next time counts from now. Each scheduled time fires at most once, guaranteed by a unique row per routine and time, even with two control planes.
- **Cost guards:** every firing's thread has a token budget (200,000 unless set), and a schedule may not fire more often than every five minutes (`routine_min_interval_secs`).
- **Clock rules:** wall-clock times in the routine's zone. A time skipped by a daylight-saving change fires once the clocks have moved (02:30 becomes 03:30); a time that happens twice fires the first time only. Hearth evaluates cron itself on `jiff`, with the system's zoneinfo and a bundled copy as fallback.
- **Records:** `routines` (migration 0011), changed in place, with removal kept rather than deleted; `routine_firings`, one per firing, whose outcome is written once (`started`, `skipped_busy`, `skipped_access`, `failed`); the thread points at its firing. New editor actions: `routine.create`, `routine.update`, `routine.remove`, `routine.run`. Viewing needs viewer.
- **Calm surface:** the console lists routines on the machine's threads page, with the schedule, the next time, who it runs as, and the last firing linked to its thread. A thread a routine started says so.
- **Not here:** triggers other than time (webhooks, pushes, pull requests), routines that keep one long thread, and notifications when a firing needs a person.

**T-D17 (piece 9, at your request: T3 Chat's incremental SVG and pele.run). Pictures in replies, drawn as they stream.**
- **What counts as a picture:** a fenced ```svg block in the agent's reply, or an ```xml block whose content is an `<svg>`. The system prompt says so in one sentence, so a model draws a diagram, chart or layout when that explains better than words.
- **Drawn while it streams:** the console closes the source written so far at its last complete tag, closing every element still open, and draws that. A partial tag, comment or entity waits for its end. Every prefix of a stream is a well-formed picture (tested for each character of a sample), and the picture is redrawn only when a tag completes. A version the browser cannot draw keeps the last one it could.
- **Safe by construction:** the picture is an `<img src="data:image/svg+xml,…">`, never inline SVG in the page. A browser runs no scripts, follows no links and loads nothing external for an SVG image. So a reply, possibly shaped by prompt injection (see Risks), cannot run code in the console or call out of it, and nothing has to be sanitized. The console's CSP already allows `data:` images; nothing is loosened.
- **Calm:** it sits on paper in both themes, since its colours are the model's. Its own `<title>` is the text alternative. The source is one click away. Above 200 KB, or when it cannot be drawn, the source shows instead.
- **Diagrams with Pele:** a ```mermaid block is rendered by [Pele](https://pele.run). It is kepano's Mermaid-to-SVG renderer from Obsidian: MIT, `pele@1.6.0` pinned, with no runtime dependencies and no `eval`.
  - Pele cannot render partial input, but Mermaid is written a line at a time. So while the reply streams, the diagram is redrawn from its complete lines, keeping the last version that rendered.
  - Once the reply is done, a diagram that does not render shows its source and Pele's reason.
  - Pele's SVG carries its own default colours, so it shows as an image on the same paper.
- **Pele runs in a Web Worker,** loaded the first time a diagram appears, as Pele's security notes advise.
  - The page's thread never parses a reply's diagram. One that takes more than 3 s is stopped by ending the worker.
  - Its options are fixed (no links, no images, a source limit), so a reply chooses the diagram, never how it is rendered.
  - The worker is served from the console's own origin, which `script-src 'self'` already allows.
- **No blank frames:** each new version loads out of sight and replaces the shown one only once the browser has drawn it (double-buffering, as CORS Chat does). A version with nothing to see yet (the root and its title, a Mermaid header alone) is not shown.
- **Sources:** no primary description of T3 Chat's incremental SVG was found. The nearest open implementation is Simon Willison's CORS Chat (Apache-2.0: tag-closing, throttling, sandboxed iframes), which this follows in idea, not code. Hearth's parser handles quoted `>` in attribute values, and shows pictures as images rather than iframes.
- **Elsewhere:** the CLI and AHP clients see the reply's text as written.

**T-D18 (needs your OK, proposed 2026-10-22). Amends T-D7: `steer_agent` queues a message for a working child.**
- **Why:** `steer_agent` starts a new run through `start_run`, which refuses while one is open. So a child that is `running` or `waiting_approval` answers "wait for it with agent_result first".
  - A parent that learns something mid-task that the child needs (a sibling's work merged, a check the host reported) must wait for the child to finish, up to 600 s per `agent_result` call, or stop it and steer it again.
  - What prompted this: on 2026-10-22, omp's agent swarm working on this repository sent exactly such a message to a busy child (omp reports it as `injected`).
  - Nobody has measured how often Hearth parents hit the refusal.
- **What changes:** when the child's run is open, the message waits instead of being refused, and the tool answers "Queued; subagent X reads it before its next model call." An idle child is steered as today: the message starts a new run.
- **Where it is delivered:** at the step boundary in `drive` (`run.rs`). That is after the reply's tool calls have their results (`resolve_calls`) and before the next request is built.
  - The loop moves the message into the child's journal as a `parent.message` event, in one transaction under the thread lock.
  - It never interrupts a model call or a tool call in progress.
  - Appending the event when the parent sends it would be simpler. But it could land between one reply's tool results, and an eval rebuild would then include a message the real request did not have.
- **The journal stays the record:**
  - `run_messages` renders a `parent.message` as a user message after the step's tool results. The eval rebuild uses the same function, so a rebuilt request is still the one the run sent.
  - `turn_entries` writes it to memory, so the log is still a function of the journal (`memory_check::rebuild_entries`).
  - The cached prefix does not change: the message comes after it, as `verify.failed` does today.
- **Exactly once:**
  - Waiting messages are rows in a new table: child, parent, the parent's tool call, text, state. A row and its `parent.message` event change in one transaction, so a message is delivered once or not at all.
  - An answer does not end the run while a message waits. The loop treats a `parent.message` after the answer as more work. `complete` checks the table inside its transaction, so a message that arrived during the last model call gets one more call.
  - A restarted control plane (T-D10) finds the row still waiting, and the recovered run delivers it at its next boundary.
  - If the run ends any other way (cancelled, failed, out of budget, stopped), the message is not delivered and nothing starts on its own. The row is marked undelivered and `agent_result` reports it, so the parent decides whether to steer again.
- **Limits:**
  - One waiting message per child. A second `steer_agent` while one waits is refused and names the waiting one. To change course, a parent uses `stop_agent`.
  - The extra model call counts toward the child's step limit and, through T-D7, the parent's budget.
  - Only the built-in loop. `drive_native` and `drive_external` have no step boundary Hearth controls, so a child on those runtimes keeps today's refusal.
- **Unchanged:**
  - Only a parent steers its child (`child()` checks `parent_thread_id`).
  - The tool's class, and its pause in `ask` mode.
  - The lock order: under the parent's run, `lock()` takes both ancestries root first, as parent tools do today.
- **What the change touches:**
  - `threads/agents.rs` (`steer_agent`) and `threads/run.rs` (the boundary, `complete`, `run_messages`, `turn_entries`).
  - A new migration for the table, and for the `parent.message` kind in thread search (0038 names the searchable kinds).
  - The console's thread view (`web/console/src/threads.ts`), the AHP projection (`ahp_host/project.rs`), and the tool's description in `tools.rs`.
- **Tests, each with a red proof:**
  - A message sent while the child runs a tool call reaches the next request after that call's result (scripted server).
  - A message sent during the final model call keeps the run going for one more call, and `agent_result` returns the later answer.
  - A restart between queueing and delivery delivers it once.
  - A child cancelled with a message waiting reports it undelivered and starts nothing.
  - A second message while one waits is refused.
  - Memory rebuilt from the journal equals the runtime's, and an eval rebuild of the request after delivery is byte-identical.
  - A child on a native runtime is refused as today.
- **Not proposed:**
  - Messages between siblings, or to all children at once. Worktrees (T-D7) and task claims (T-D11) already answer "are we colliding" and "who is doing what", as data.
  - A child asking its parent a question mid-run. Wait until runs show children ending early only to ask.
  - People sending a message into a running thread. `start_run` still refuses; the same table could serve it later.

## Data model (Postgres, migration 0006)

- `threads`: id, team, machine, started_by, parent_thread_id, depth, title, model, mode (`ask`/`auto`), state (`idle`, `running`, `waiting_approval`, `waiting_budget`, `paused_access`, `failed`, `stopped`), working directory, worktree branch, token budget, profile digest, lease owner and expiry, created and updated times.
- `thread_events`: (thread, seq) dense from 1, at, actor (person, agent, system), kind, payload. Append-only (trigger). This is the journal and the source of AHP's `serverSeq`.
- `thread_tool_calls` (built in 0007): (thread, call id), the run and reply it belongs to, position, tool, arguments, class (`inside`/`outside`), state (`proposed` → `pending_approval` → `approved`/`denied` → `running` → `done`/`failed`/`uncertain`, and `cancelled` from any open state), decided by and when, started and finished times. A trigger allows only these transitions, and fixes every other column. Results are journal events (`tool.result`), not columns.
- `thread_memory_log`, `thread_memory_nodes` (insert-only), `thread_memory_view` (parts, batch target): OptChat per thread.
- `model_calls`: the ledger (T-D8).
- Piece 3's migration (0007):
  - sets the `threads.mode` default to `auto` (0006 created it as `ask`), and adds `workdir` and `verify` to `threads` (T-D13);
  - adds `thread_tool_calls` and each tool's `inside`/`outside` class;
  - adds `papercuts` and `papercut_occurrences` (T-D12).
- Piece 5's migration adds `machine_tasks`, `task_links` and `task_events` (T-D11). The `task_events` table is append-only.
- New audit actions:
  - `thread.create`, `thread.message`, `thread.mode`, `thread.cancel`;
  - `tool.approve`, `tool.deny`, `tool.exec` (with a digest of the command, not its output);
  - `task.release` (a person releasing a claim);
  - `papercut.resolve`.

## Authorization (added to `authorize()` with table tests)

| Action | Needs |
|---|---|
| `thread.view`, attach | `viewer` on the machine |
| `thread.create`, `thread.cancel` | `editor` on the machine |
| `thread.message`, budget changes, `tool.approve`, `tool.deny` | the thread's starter, still `editor` |
| `thread.mode` | the thread's starter, still `editor`; never the agent |
| tool execution, task tools, `papercut` | the thread's starter still `editor` (checked per call) |
| viewing a machine's tasks | `viewer` on the machine |
| `task.release` | `editor` on the machine |
| viewing papercuts | team member |
| `papercut.resolve` | team admin |
| viewing a machine's routines and their firings | `viewer` on the machine |
| `routine.create`, `routine.update` (change, pause, resume), `routine.remove`, `routine.run` | `editor` on the machine |
| a routine's firing | the person it runs as, still `editor` (checked at each firing; the routine pauses if not) |

## Pieces of work

One at a time; each ends with its tests passing and every new guard proven red.

0. **Lift and harness.** Copy the agent crates (T-D6), prune, compile in the VM. Add a scripted model server for tests: OpenAI-compatible and Anthropic streaming, replies chosen by a script, records every request.
1. **`hearth-optchat`.** Port the core with the four changes (T-D3). Tests: the two fixture replays; prefix stability over a scripted 400-message run; a summary that fails ten times becomes the fallback cut and never changes; the view persists across a reload with identical bytes.
2. **Thread journal, model client, ledger.** Chat-only threads (no tools) over HTTP: create, message, stream the answer, cancel, budget stop, restart recovery for an in-flight model call.
3. **Tools in the machine, approvals and papercuts.**
   - The SSH tool runner (T-D2), `ensure_running`, timeouts and process-group kill, and the four tools.
   - Inside and outside tools, the modes with `auto` as the default, and the pause-and-continue flow (T-D4).
   - Uncertain calls after a restart, the per-call access check, and idle interplay (T-D9).
   - The `papercut` tool and automatic capture (T-D12).
4. **AHP host subset and CLI.** T-D5; `hearth thread new <team>/<machine> "<task>"`, `attach`, `approve`, `deny`, `mode`, `cancel`, `list`. Test: reconnect from every sequence number in a recorded thread gives the same history.
5. **Subagents, worktrees and the task graph.** T-D7 with its limits, and T-D11. Children claim tasks from their parent's machine graph.
6. **Console Threads page and the smoke.** Thread list per machine and team, live view with streaming, pending approvals with approve and deny, mode switch; a machine's task graph; the team's papercut inbox. `scripts/smoke-threads.sh` for the "done means" list, plus the console's Playwright flow extended to approve a call from the browser.

7. **Changes and worktrees** (added at your request; T-D14).
8. **Routines** (from your note on persistent teammates; T-D16): schedules, firings, the scheduler, HTTP and CLI, the console's Routines card, and `scripts/smoke-routines.sh` on a real machine.

Then one **live run** against a real provider or a self-hosted model, recording turns, tool calls, cost and the cache-read share. It is reported, not gated (real models are not deterministic).

## Risks

| Risk | Response |
|---|---|
| The lifted chain is large (about 21,000 lines) for what the slice uses | Prune at step 0; keep only what a test exercises; record what was dropped |
| AHP is young (spec two weeks old, many open issues) | Small host subset in one module; pin the version; own types if `ahp-types` does not hold up |
| Prompt injection through tool output (a README telling the agent to exfiltrate), with `auto` as the default (T-D4) | Machines hold no provider keys or forge credentials; anything that leaves through Hearth asks first; every command is journaled; `ask` per thread; opt-in egress settings later. Code on the machine can still be sent out by `bash` until egress settings exist: an accepted risk, stated here |
| Automatic papercut capture turns into noise | Only platform friction is captured, never a merely failing command; deduplicated with counts; resolving needs a note |
| The task graph grows into ceremony (as the Beads wrapping did in Company OS) | Five tools and two link types; no gates, no sync, no external store; a test fails if a tool is added without a plan change |
| Our own compressor prompts summarise worse than the gist's | The live run reports `zoom` use and summary sizes; a summary-quality eval is a follow-up, not part of this gate |
| Cache hits never measured anywhere before | Ledger records cache-read tokens; the scripted test proves byte-stable prefixes; the live run reports the real share |
| SSH per tool call adds latency | Measure in the smoke; reuse one connection per thread (ControlMaster) if it matters; vsock daemon is the fallback |
| Model cost while testing | Every automated test uses the scripted server; only the one live run spends money, on your key or a local model |

## Needs from you

1. Changes, if any, to T-D13 (the spawn payload as the definition, `verify`, no YAML), which piece 3 built from your notes.
2. An OK, changes or a no for T-D18 (`steer_agent` queues a message for a working child), which amends T-D7. Nothing of it is built.

## After this slice: learning skills from a team's own repo (not built here)

The aim is to make the agent better at one team's repo, from that repo's history, inside the installation. No traces leave it, so this is per installation, not pooled across customers.

How it would work, as a job that runs on a Hearth machine:
1. **Tasks.** Mine verifiable bug-fix tasks from the repo's history: commits with tests, as gskill's SWE-smith step does. Add the machine's closed tasks whose note records how they were verified (T-D11).
2. **Rollouts on clones.** Run each attempt on a clone of the machine, isolated, in parallel and metered, instead of in Docker containers.
3. **Optimize.** GEPA's `optimize_anything` proposes a skill text from pass/fail results, test output and traces. The tests on the clone are the evaluator. GEPA is MIT, currently 0.1.4; pin it, since 0.x releases broke things.
4. **Activate with a person.** The result is a proposed skill for the machine's agent profile. It goes live only after a verified re-run and a person's approval: the approved self-update pattern, and Company OS's trace-to-skill promotion contract.

Before it can be built:
- tools and verification (this slice);
- the keyless gateway, so the job's model calls are metered;
- agent profiles as data (the Bots/Orbs slice);
- clones for threads (Orbs).

The same loop could later tune the memory summary prompts and the tool descriptions, once each has an evaluator. It is GEPA's small number of rollouts that makes it fit a single installation: its paper reports up to 35 times fewer rollouts than GRPO. The gskill results so far are self-reported on two or three repos (CAIS 2026 demo), so measure here before believing them. gskill defaults to 600 rollouts, so the job needs its own budget in the ledger.

