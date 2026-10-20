# A03 and A04: racing edits and file replacement (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04), real non-root sshd with the agent key
and a CA certificate, release profile with `hearth-control.opt-level=0`.

## A03: racing edits

`edit_file` already sent the SHA-256 of what it read and refused a changed
file, but the check and the final `mv` were not atomic.

- `tests/file_edits.rs`: 8 concurrent `edit_file` calls replace the same text in
  one file. Exactly one may succeed, and the file must hold that edit.
- RED on the source before this change (hash check, no lock): 2 of 5 runs
  failed with 3 and 4 editors all reporting success (`[2, 3, 1]`, `[7, 3, 2, 0]`):
  silently lost updates.
- Fix: `write_raw` takes `flock` on the target's directory (fd 9) before the
  symlink check, hash check, temp write and rename; every write takes it, so
  a `write_file` cannot slip between an edit's check and its rename. An edit
  refuses on a machine without `flock`; a plain write goes ahead.
- GREEN: 10 of 10 runs; `thread_tools` 27, `p0_ssh_limits` 5.

## A04: modes and symlinks

Already fixed in the working tree before this pass (`cp -p` before writing, and
refusing to write through a symlink); `thread_tools::write_file_preserves_mode_and_refuses_symlinks`
covers it. Isolated mutants in the VM copy: removing the symlink refusal failed
at `thread_tools.rs:247`; removing the permission copy failed at `:254`.

Not covered: non-regular targets (FIFOs, devices), guests without `flock`.
