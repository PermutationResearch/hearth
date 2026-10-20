# Trying Hearth with what we have (2026-10-20)

**Asked:** "test it out with what we have and see what seems to be missing."

## What could run, and how

- **No real machine.**
  - fcnest cannot boot a guest: the filesystem appliance needs systemd's
    `PrivatePIDs=` (v257 or later), and fcnest has 255
    ([real-stack gate](../real-stack-gate-2026-10-20/README.md)).
  - `hearth machine create` fails with `409 no host has image ubuntu`.
- **The agent loop with a real model.**
  - `tests/real_model_journey.rs` is opt-in. It runs the whole thread
    loop with a real OpenAI-compatible model instead of a script: real
    Postgres, the HTTP API, real SSH tools on a local sshd standing in for
    the machine, and the configured scripted LSP and DAP servers.
  - It covers eight scenarios:
    - build and verify;
    - an approval in `ask` mode;
    - `lsp_rename`;
    - `debug`;
    - a model switch (successor);
    - resuming the original thread;
    - a cancel;
    - a small budget.
  - Every thread's memory is checked at the end.
- **Models.**
  - Only `qwen2.5:1.5b` works. Ollama lists `qwen2.5:7b` but cannot load
    it: "not found, try pulling it first". Its files are on the LaCie
    model store, and re-pulling is 4.7 GB that was not approved.
  - Hearth's two model slots, `chat` and `small`, both point at
    `qwen2.5:1.5b`. The switch therefore tests the mechanics, not a better
    model.
- **Run 1: Ollama** (`run1-ollama-4k.jsonl`), as the person's setup serves
  it.
- **Run 2: llama.cpp `llama-server` b9910** (`run2-llamacpp-16k.jsonl`).
  It serves the same model file with `-c 16384` on Mac loopback. No
  download, and Ollama untouched.
- **The console.**
  - `scripts/dev-stack.sh` (Dex, control plane, console) ran with no host.
    I signed in as the test admin in the browser pane, and the stack
    removed its database and work directory when stopped.
  - The thread pages need a machine, so they were not reached.

## What worked

- **Tool calls.** Real tool calls ran on the stand-in machine and were
  journaled with their file records:
  - `write_file` recorded the write;
  - `lsp_rename` renamed `lib.txt` and `main.txt` end to end in run 1.
- **Approvals.** In `ask` mode the model's `write_file` waited
  (`tool.pending`), was approved over the API, then ran (run 2).
- **Verify.** The verify gate caught a model that claimed "It worked"
  without creating the file: `verify.failed` three times, then
  `turn.failed`.
- **Model switch.**
  - The successor started on `small` with the predecessor's memory: its
    answer referred to the earlier turn.
  - Resuming the original stayed on `chat`, and `thread.succeeded` sits in
    its journal.
  - Every thread's memory check passed in both runs: 7 threads each,
    expected equal to stored.
- **Cancel.** A cancel of `sleep 120` was journaled honestly when its
  cleanup could not be confirmed (run 2; see finding 1).

## What seems to be missing or broken

### Defects found

Defects 1–7 are fixed in
[model-call-rules](../model-call-rules-2026-10-20/README.md). The cancel
part of defect 1 keeps one behavior on purpose: a cancelled command still
ends the turn as "reconciliation required".

1. **A cancel early in a command can leave it running.**
   - The command kept running for at least 51 s after the cancel.
   - A cancel kills the remote process group by the id the group reports
     on stderr. A cancel before that line arrives kills only the local
     `ssh`, and the command, in its own session, keeps running.
   - Probe (`run_machine_tool` `bash`, cancelled after a delay):

     | Delay | Result |
     |---|---|
     | 20 ms | leaked |
     | 100 ms | leaked |
     | 0 ms, 50 ms | nothing left running |
     | 200 ms and later | stopped and confirmed |

   - The journal is honest: "remote cleanup unconfirmed", reconciliation
     required.
   - A person's cancel then ends the turn as `turn.failed`, not
     `turn.cancelled`.
2. **Nothing checks the prompt against the model's real context window.**
   - Hearth's fixed prompt (system text and 24 built-in tool schemas) is about
     3,500 tokens by Ollama's count and about 4,400 by llama.cpp's,
     before any history.
   - Ollama served `qwen2.5:1.5b` with a 4,096-token window (`/api/ps`).
     When the prompt plus the reply passed it, Ollama shifted the context
     (`n_discard = 2045`, `truncated = 1`). That dropped the start of the
     prompt, where the system text and tools are.
   - 3 of 8 scenarios died on their first call with an empty reply. With
     16k (run 2), none did.
   - `context_window_tokens` is used only for telemetry. Nothing compares
     the prompt plus `max_output_tokens` with the window or asks the
     server for it: llama.cpp `/props` reports `n_ctx`, and Ollama
     `/api/ps` reports `context_length`.
3. **A transient model failure fails the turn at once.**
   - `Model::converse` makes one attempt (`max_attempts: 1`).
   - An empty reply is marked not permanent, yet it was not retried. The
     same holds for 429 and 5xx answers.
   - Nothing had run, so a retry would be safe.
4. **People see a Rust debug dump.**
   - The `turn.failed` error was `the model call failed: TransportError {
     message: "provider completed the request but returned neither message
     content nor tool calls", boundary: ProviderRejected { permanent: false
     }, server_delay: None }`.
   - The cause is `format!("{e:?}")` in `models.rs`.
5. **`debug` reports success when the adapter crashed.**
   - The model gave a nonexistent program, and the scripted adapter died
     with a traceback.
   - The result was `is_error: false`, with text "no breakpoint was hit /
     the debugger ended the session (adapter exited): Traceback…".
6. **`lsp_find` on a directory** says "no language server is configured
   for . files".
7. **A budget can be overshot by a whole call.**
   - Budget 6,000; used 9,116.
   - The budget is checked before each call, never reserved, so a single
     call can pass it by its full prompt size.

### Design gaps

8. **Verify runs after every turn, including questions.**
   - A question-only turn fails while the project's check fails. "What
     command did you use?" failed three verify rounds, and so did the
     successor's first question.
   - Successors inherit `verify`, so this carries over to them.
9. **An attach needs no approval in `auto`.**
   - In run 1 the model called `debug` with an invented `pid: 60484`. It
     was refused only because no breakpoints were given.
   - `debug` is an inside-the-machine tool, so in `auto` an attach to any
     of the person's processes runs without approval.
   - Yama `ptrace_scope` 1 blocks most such attaches on Ubuntu, but not
     every host sets it.
10. **First-run console.**
    - An instance admin cannot create a team in the browser: the page
      gives `hearth team create`.
    - There are no pages for hosts or images.
    - "New machine" shows "No images on any host" without saying a host
      must be enrolled.
11. **The model switch has no console control and no CLI command**
    (`hearth thread` has none).

### The small model, not Hearth

`qwen2.5:1.5b` often:

- wrote tool calls as prose;
- invented paths, such as the parent of the working directory or
  `/home/user/src`;
- "deleted" a file by writing it empty, then said it was deleted.

Hearth recorded what actually happened: a 0-byte write to `scratch.txt`.

## Not tried

- A real Firecracker machine, and the browser thread pages: no host.
- Hosted providers (Anthropic, OpenAI): no key.
- A model above 1.5B: `qwen2.5:7b` would need a re-pull.
