# ra-jit development and disk GC

Use Hearth's local wrapper from this checkout:

```bash
bash scripts/ra-jit.sh test -p hearth-optchat --lib
bash scripts/ra-jit.sh build -p hearth-cli
bash scripts/ra-jit.sh status
```

Install the matching ra-jit companion binaries and Rust toolchain first. The
installed 0.1.0 binary used for the GC probe requires Rust 1.99.0. If installed
under `~/.local/bin`, include that directory on `PATH`. Keep the
checkout, target directory, flags and daemon stable to preserve warm builds.
`[ra-jit]` in the completion line establishes that the daemon served the build;
a Cargo fallback does not establish warm JIT reuse. Execute changed behavior and
verify it with ordinary rustc before relying on JIT results for correctness.
This wrapper does not install tools, sync a VM, or change global Cargo settings.

## Shared cache across worktrees

The default local function store is already shared by all Hearth worktrees for
the same user: `${XDG_CACHE_HOME:-$HOME/.cache}/ra-jit/store`. On this Mac,
with no cache overrides, that is `/Users/cno/.cache/ra-jit/store`. It also serves
other projects using this ra-jit installation. No new directory, copied cache,
symlink, or global Cargo configuration is required.

Use the same ra-jit installation and compatible Rust toolchain in each worktree.
From each checkout, `ra-jit status` prints the client-selected store and daemon
status. `bash scripts/ra-jit.sh gc --dry-run` also prints the selected store;
older worktrees without Hearth's wrapper can use `ra-jit cache stats`. If
`RA_JIT_CACHE` or `XDG_CACHE_HOME` differs between shells, they may select
different stores. `RA_JIT_CACHE=off`, `0`, or an empty value disables the store.
The daemon reads the store setting when it starts, so a client status path does
not by itself prove which store an already-running daemon opened. Do not stop a
daemon another session is using. Use consistent settings before starting a new
daemon; an intentional override shared by shells can be set as follows:

```bash
export RA_JIT_CACHE="$HOME/.cache/ra-jit/store"
```

Use the same profile, target, toolchain and relevant build flags for the best
reuse. Different source revisions can reuse compatible entries, but edits and
configuration changes can cause misses. Keep Cargo target directories owned by
their worktrees; the shared ra-jit function store does not make Cargo build
artifacts or lockfiles a shared target directory. The budget and LRU GC apply
to the whole selected store, across all its projects.

### Retention budget on this Mac

Hearth's wrapper defaults `RA_JIT_CACHE_MAX` to `4G` when it is unset, and
preserves explicit values (including `off`). The user's zsh startup and Cargo
`[env]` configuration also set an overrideable `4G` default for new sessions and
ordinary Cargo compiler processes. This is user-wide because the store is
user-wide. Existing shells and an already-running daemon keep their old
settings. Cargo's `[env]` applies to compiler child processes, not to external
`cargo ra-jit` subcommands; use the Hearth wrapper or export the variable before
running that subcommand from a shell that has not loaded the zsh default.
Standalone `ra-jit cache gc` also uses its own environment.

On 2026-10-27, the shared store had 1.655 GiB of sealed packs, all used within
an hour; the adaptive limit was about 1 GiB. A 4 GiB budget accommodates that
observed set with roughly 2.4 times its size in total room. It is not a hard
promise to retain every entry if the working set grows or free disk space falls.
Choose a smaller or larger limit explicitly with `RA_JIT_CACHE_MAX`, accounting
for space used by Cargo targets and the rest of the machine. The wrapper's
`gc --dry-run` shows the effective client budget.

On this Mac, remove the added `RA_JIT_CACHE_MAX` block from `~/.zshenv` and the
corresponding entry in `~/.cargo/config.toml` to undo the user-wide defaults;
the Hearth wrapper still defaults to 4 GiB unless it is changed or overridden.

Keep each daemon's source and target directories available for its lifetime. A
worker whose target is deleted can lose its executable and link outputs. If a
worker fails, inspect `ra-jit status` and its log, check the saved target still
exists, and coordinate before stopping a daemon used by another session.

A local controlled probe used two temporary Git worktrees containing the same
Hearth OptChat source, separate Cargo targets and fresh daemons, and one isolated
store. The second daemon loaded cached analysis data for 26 crates created by the
first; both edited programs ran through `[ra-jit]` with the expected output.
That proves reuse of those entries, not a cross-worktree speedup or a compiled
function-cache hit. See the [probe record](../verification/ra-jit-shared-worktrees-2026-10-27/README.md).

## Checks and managed restarts

`bash scripts/ra-jit.sh check -p hearth-control --lib` uses ordinary Cargo
and clears the workspace JIT wrapper for that invocation. The installed JIT
checker reported unresolved imports from other workspace test targets for this
focused check, while ordinary Cargo passed it. This is a workaround, not a fix
to the upstream checker. Set `HEARTH_RA_JIT_CHECK=1` to try the native checker;
calling `cargo ra-jit check` directly also uses it. The wrapper preserves the
check arguments and exit status. Build, run and test still use ra-jit.

For an intentional restart, coordinate with other users of the daemon and run
through the machine-wide build queue when available:

```bash
bash scripts/ra-jit.sh stop
bash scripts/ra-jit.sh restart -- build -p hearth-control
```

The managed stop verifies that the daemon and caller select the same store and
that the budget covers its sealed and open packs. It refuses an active build
queue holder unless the caller owns that ticket. It checkpoints the packs with
hard links under the native collection lock, stops the daemon, and restores any
pack removed during shutdown. A failed restoration leaves the checkpoint in
place and prints its path; after resolving the problem, recover it with:

```bash
bash scripts/ra-jit.sh restore-checkpoint /path/to/.hearth-rajit-checkpoint-... 
```

The checkpoint needs hard-link support on the store filesystem. The queue check
is a snapshot, so use the queue to exclude concurrent builds and ensure any
unqueued builds are idle. Direct `ra-jit stop`, automatic daemon restarts, and
other processes using a smaller budget bypass this protection. Subsequent GC
can still evict entries if the working set grows beyond the budget. No live
shared daemon was restarted to verify this behavior; an isolated native-store
probe is documented [here](../verification/ra-jit-check-restart-2026-10-27/README.md).

## Collect disk garbage

```bash
bash scripts/ra-jit.sh gc --dry-run
bash scripts/ra-jit.sh gc
# An explicit budget for this collection:
RA_JIT_CACHE_MAX=2G bash scripts/ra-jit.sh gc
```

The command prints the selected store path and budget, then native GC reports
packs/bytes evicted, small packs merged, abandoned open packs recovered, temporary
files removed, and packs/bytes retained. The dry run reads metadata only; it does
not predict exactly which packs a later collection will evict.

The collector is ra-jit's own `cache gc`, with its collection lock and LRU
ordering. It recovers only unlocked abandoned writers and removes only eligible
old unlocked temporaries. Running workers can continue reading mapped packs.
Cargo target artifacts, daemon state, Hearth data and VM disks are not collected.
There is no `cargo clean` or automatic daemon restart.

Build, run, test and check commands check the store before the command and after
success. Under budget, without temporary files, this reads metadata and leaves
the cache alone. A GC failure warns and preserves Cargo's exit status. Explicit
`gc` failures return nonzero. `HEARTH_RA_JIT_GC=0` disables automatic maintenance.

`RA_JIT_CACHE` selects the function store. Its default is user-wide:
`${XDG_CACHE_HOME:-$HOME/.cache}/ra-jit/store`, already shared across checkouts,
including Hearth. The printed path makes that scope visible. Use the same
`RA_JIT_CACHE` as the command that started the daemon; setting it later does not
move a running daemon's store. `RA_JIT_CACHE_MAX` is the packed-byte budget;
without an override Hearth's wrapper uses 4 GiB; native ra-jit without a
setting calculates an adaptive disk budget. A one-command override changes this
collection, not the running daemon's startup configuration.

Maintenance refuses a zero-byte budget or a format mismatch instead of resetting
the store. Disabled and uninitialized stores are left alone. LRU gives recently
used packs priority, but a budget smaller than the working set can still evict
code needed after a restart. This bounds the function store, not Cargo's target
directory, and does not repair compiler correctness bugs. Files another process
still has mapped may release disk space only when that process drops them.

See the [upstream cache contract](https://github.com/indexable-inc/ra-jit/blob/main/docs/cache.md)
and the [local verification](../verification/ra-jit-gc-2026-10-27/README.md).
