# Read-only `bash` commands run in `ask` mode (2026-10-22)

**Asked:** "do what labs do": tie approval to side effects, and let a call
that only reads run unasked even in the stricter mode.

**Plan:** [T-D4](../../plans/slice-threads.md), the `ask` bullet.

## What the labs do

From each product's own documentation and source, read 2026-10-22:

- **Claude Code.** Its read-only tools and a built-in set of read-only
  shell commands run without a prompt in every mode. The documented set
  includes `ls`, `cat`, `echo`, `pwd`, `head`, `tail`, `grep`, `find`, `wc`,
  `which`, `diff`, `stat`, `du`, `cd` and read-only forms of `git`. The full
  set is not published. Explicit ask rules win over every mode. Source:
  code.claude.com/docs/en/permissions, "Read-only commands".
- **Codex.** Its "known safe" command list and its `untrusted` policy were
  deleted on 2026-08-19 (openai/codex `942af84`). Git had been dropped from
  the list the same day (`3b45c29`), because repository configuration can
  make even read-only git commands run helper programs. Codex now relies on
  its sandbox, rules files and a small dangerous-command check. Its last
  word-only shell parser is still in `codex-rs/shell-command/src/bash.rs`.
  Licence: Apache-2.0.
- **Cursor.** File reads and searches need no approval. Terminal commands
  need approval unless allowlisted, run in its sandbox, or passed by its
  Auto-review classifier. Source: cursor.com/docs/agent/security.

Hearth's `ask` mode is closest to Claude Code's default mode: changes wait
and reads run. Hearth already tied approval to side effects:
- each tool declares `changes`, and `ask` holds only those that change
  something;
- an outside tool waits in every mode, which is the "always ask" override.

**The gap was `bash`.** It is declared as changing, so `ask` held every
command, including `ls` and `cat`.

## What was built

- **`read_only::command`** (`crates/hearth-control/src/read_only.rs`)
  decides whether a command, as `sh` would run it, only reads.
  - **The parser** accepts plain words joined by `&&`, `||`, `;` and `|`.
    Single-quoted text is literal. Double-quoted text may not hold `$`,
    `` ` `` or `\`.
  - **It refuses:**
    - redirections and substitutions;
    - variables, globs, `~` and braces;
    - assignments;
    - grouping, comments, newlines, backgrounding (`&`) and empty commands;
    - commands over 10,000 characters.

    This follows Codex's word-only check.
  - **Programs that only read**, with any arguments:
    - `cat`, `cd`, `cut`, `diff`, `du`, `echo`, `expr`, `false`, `grep`;
    - `head`, `id`, `ls`, `nl`, `numfmt`, `paste`, `pwd`, `rev`, `seq`;
    - `stat`, `tac`, `tail`, `tr`, `true`, `uname`, `wc`, `which`, `whoami`.
  - **Programs with conditions:**

    | Program | Waits when |
    |---|---|
    | `find` | it has `-exec`, `-execdir`, `-ok`, `-okdir`, `-delete`, `-fls` or `-fprint*` |
    | `rg` | it has `--pre`, `--hostname-bin`, `-z` or `--search-zip` |
    | `base64` | it has `-o` or `--output` |
    | `sed` | it is anything but `sed -n <N>p` or `sed -n <N>,<M>p`, with at most one file |
    | `sort` | it has `-o` (alone or among short flags), `--output` or `--compress-program` |
    | `file` | it has `-C`, `--compile`, `-m`, `--magic-file`, `-f` or `--files-from` |
    | `uniq` | it names a second file, which it would write |

    The list is Codex's last known-safe list (`is_safe_command.rs` at
    `3b45c290`), plus `diff`, `du`, `sort` and `file` from Claude Code's
    documented set.
  - **Two choices differ from those lists:**
    - **`git` always waits.** Codex dropped it for the reason above.
      Claude Code still runs read-only forms of it.
    - **`uniq` is narrower.** Codex took it with any arguments, but
      `uniq IN OUT` writes `OUT`.
  - **A program named by its path** (`/bin/ls`) waits.
- **`tools::changes(spec, arguments)`.** A call changes something if its tool
  declares `changes`, except a `bash` command `read_only::command` accepts.
  `tools::needs_approval` now takes the call's arguments and uses it. `auto`
  is unchanged.
- **Two tests relied on a read-only command waiting in `ask`:**
  - `a_revoked_starter_cannot_approve_until_access_is_restored` used `true`
    and now uses `touch checked.txt`;
  - the console end-to-end test (`scripts/smoke-console.sh`,
    `web/console/e2e/console.spec.ts`) used `echo hello-from-the-agent` and
    now uses `echo hello-from-the-agent | tee hello.txt`.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, at one
compile job, against PostgreSQL 16.15.

- **`tests/read_only_commands.rs`**, 11 tests:
  - plain reads run;
  - a chain reads only if every command does;
  - shell that could write, run or expand waits;
  - programs not known to read wait, `git` included;
  - one test each for `find`, `rg`, `base64`, `sed`, `sort`, `file` and
    `uniq`.
- **`ask_mode_runs_a_command_that_only_reads_and_holds_one_that_writes`**
  (`tests/thread_tools.rs`). In `ask`, `cat plan.txt` runs at once, and its
  output reaches the model. Then `cat plan.txt > copy.txt` waits, nothing is
  written until it is approved, and once approved it runs.

| Run | Result |
|---|---|
| `read_only_commands`, `thread_tools` | 11 and 32 passed |
| The whole `hearth-control` suite (`cargo test -p hearth-control`, no features) | 107 test binaries: 606 passed, 0 failed, 15 ignored |
| `cargo clippy -p hearth-control --all-targets --keep-going -- -D warnings` | passed |
| Console `npm run typecheck` (which checks `e2e/` too) | passed |

**Not run:**
- **The console end-to-end test** (`scripts/smoke-console.sh`), whose
  command changed. It needs the full stack and a browser.
- **The 84 tests behind the `synthetic-provider` feature.** None of them
  calls `needs_approval` or runs `bash` in `ask`. The one that uses `ask` is
  ignored (it needs a live guest), and its command writes a file, so it
  would still wait.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py`, `mutants.py`). Logs are in `mutant-logs/` and results
in `mutants.json`. All 11 were red at their test on the first run, at the
test's own assertion.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `ask-ignores-read-only` | `ask` holds every `bash` call again | the read is `pending_approval` |
| `every-bash-read-only` | every `bash` call counts as a read | the write runs without approval |
| `redirection-allowed` | `>` and `<` taken as plain | `echo hi > out.txt` |
| `background-allowed` | a lone `&` taken as a separator | `cat a.txt & cat b.txt` |
| `variables-in-double-quotes` | `$` allowed inside double quotes | `echo "$HOME"` |
| `long-commands-inspected` | no length limit | a 10,005-character `echo` |
| `git-read-only` | `git` on the list | `git status` |
| `find-exec-allowed` | `find -exec` allowed | `find . -exec rm` |
| `rg-pre-allowed` | `rg --pre` allowed | `rg --pre=cat x` |
| `sed-any-script` | any `sed -n` script allowed | `sed -n 'p;w copy' notes.txt` |
| `uniq-output-allowed` | `uniq` with two files allowed | `uniq in.txt out.txt` |

**Not proven red:** the assignment check (`FOO=1 ls`). It is redundant with
the program list, since `FOO=1` is never a listed program, so removing it
passes every test. It stays as a second line of defence.

## What this does not do

- **No rules of the team's own.** The labs let a person add ask, deny or
  allow rules, such as "always ask before `git push`" or "allow
  `cargo test`". Hearth has only the tool-level override: an outside tool
  waits in every mode.
- **`ps`, `docker`, `printf` and the other commands Claude Code also runs
  read-only are not on the list.** Each would need its own conditions.
- **A program found on `PATH` was trusted to be the real one.** A command
  placed earlier on the machine's `PATH`, for example while the thread ran in
  `auto`, would run under the listed name. Closed on 2026-10-23: such a
  command now runs with only the system's programs
  ([pinned path](../read-only-commands-pinned-path-2026-10-23/README.md)).
