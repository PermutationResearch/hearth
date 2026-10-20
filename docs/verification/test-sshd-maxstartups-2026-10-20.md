# Flaky concurrent-edit test: sshd MaxStartups (2026-10-20)

**Symptom.** `tests/file_edits.rs`
`concurrent_edits_never_silently_overwrite_each_other` failed 2 of 5 runs in
`fcnest` with `could not reach the machine: ` (an empty reason). It had
passed in earlier workspace runs.

**Cause.** The fixture sshd's log was captured from a failing run:

> beginning MaxStartups throttling
> drop connection #10 from [127.0.0.1]:50376 … past MaxStartups

The test's concurrent editors open more than ten SSH connections that are
still authenticating at once. OpenSSH's default `MaxStartups 10:30:100`
drops some of those at random.

**Fix (test fixture only).** `tests/common/sshd.rs` sets
`MaxStartups 64:30:128`, with a comment saying why. Afterwards: 10 of 10
runs passed. (Later the same day the fixture moved to one `sshd -i` per
connection on a held port, where no throttle applies;
[test-sshd-port-race](test-sshd-port-race-2026-10-20/README.md).)

**Production, set later the same day.** Guests now use `MaxStartups
64:30:128` (hearth-host's `SSHD_DROPIN` and `images/nixos/guest.nix`),
checked with a real `sshd -T`
([command-writes](command-writes-2026-10-20/README.md)). The rest of this
section is the finding as it stood: Hearth guests kept OpenSSH's default. A machine that
gets more than ten concurrent connections while they are still
authenticating can refuse some. That could happen with several agent
threads, subagents and terminals on one machine. The tool call then fails
as "could not reach the machine" with an empty reason, because the dropped
connection leaves no stderr.

Two possible changes, neither made:

- a higher `MaxStartups` in the guest configuration (a security setting,
  for the owner to decide);
- a retry when SSH failed before the remote group started. That retry is
  safe because nothing ran, so the "uncertain = never re-run" rule does
  not apply.
