# The test sshd fixture holds its port (2026-10-20)

**The flake.** In one full `hearth_app` run, two tests that pass alone
failed:

- `changes::a_run_records_what_it_changed`: the snapshot's SSH said "REMOTE
  HOST IDENTIFICATION HAS CHANGED";
- `subagents::at_most_four_run_at_once`.

Both passed five reruns of five
([model-call-rules](../model-call-rules-2026-10-20/README.md)).

**Cause.** `tests/common/sshd.rs`:

1. bound `127.0.0.1:0` to find a free port;
2. let the port go;
3. started a daemon `sshd` on it;
4. waited until *something* accepted connections there.

In a full parallel run, between steps 2 and 3 another test could take the
same port. This sshd then failed to bind, and the readiness check passed
against the other server. The test's SSH reached another test's sshd, and
the pinned host key refused it. `ssh_duplex.rs` had the same pattern in a
fixture of its own.

## Fix

- **One port, held.** `common::sshd::Served` binds the port once and holds
  the listener until the fixture is dropped.
- **One sshd per connection.** Each accepted connection is handed to its
  own `/usr/sbin/sshd -i` (inetd mode, the way a guest's vsock connections
  are served), with the socket as stdin and stdout and sshd's messages
  appended to the fixture's log.
- **Teardown.** Dropping it stops the accept loop and ends every session
  still open.
- **Both fixtures use it:** `TestSshd`, and the duplex test's
  `ForceCommand` fixture.
- **Config.** `Port`, `ListenAddress`, `PidFile` and `MaxStartups` left the
  fixtures' `sshd_config`: inetd mode ignores the first three, and with one
  sshd per connection there is no throttle. Guests keep `MaxStartups
  64:30:128` ([command-writes](../command-writes-2026-10-20/README.md)).

## Test and red proof

`tests/test_sshd_fixture.rs` `nobody_can_take_the_port_before_the_fixture_serves_it`:

- At the moment the port is chosen (`TestSshd::start_racing`), another
  listener tries to bind it, as a test alongside could. That must fail.
- `ssh-keyscan` on the port must then return the fixture's own host key.

**Mutant** (`mutants.py`, `mutants.json`): the port is let go while the
fixture starts, as before. The other listener takes it, and the fixture
then fails with "Address already in use": red.

## Results (aarch64 `fcnest`)

- **New test.** `test_sshd_fixture`: 1/1. The SSH-heavy suites pass on
  the new fixture: `ssh_duplex` 5/5, `file_edits` 2/2 (the concurrent-edit
  test that once needed `MaxStartups`), `command_writes` 5/5 (with the
  early-cancel test), `edit_records` 5/5.
- **Two tests changed their setup.**
  `thread_tools::unconfirmed_remote_cleanup_stops_the_batch_before_later_effects`
  and `worktree_removal::a_turn_cannot_start_while_its_worktree_is_being_removed`
  appended a `ForceCommand` to the fixture's config, then sent `SIGHUP` to
  the daemon through `sshd.pid`. There is no daemon now, and each
  connection reads the config, so they call the new `TestSshd::add_config`
  instead. Their assertions are unchanged. On the first full run, before
  this, both failed reading `sshd.pid`.
- **Whole tree**, with every file the mutant edited touched first:
  - `cargo fmt --all -- --check` and
    `cargo clippy --workspace --all-targets -- -D warnings`: clean.
  - `cargo test --workspace --no-fail-fast`: 1,005 passed, 0 failed, 32
    ignored (165 suites).
  - `hearth-control` as `hearth_app`, twice in a row: 402 passed, 0
    failed, 5 ignored, both times.
