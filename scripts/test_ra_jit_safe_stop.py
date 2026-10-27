import fcntl
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('ra-jit-safe-stop.py')
PACK = 'a' * 64 + '.pack'
OPEN = '123-456.open'

class SafeStopTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.store = self.root / 'store'
        self.bin = self.root / 'bin'
        self.daemon = self.root / 'daemon'
        self.daemon.mkdir()
        self.queue = self.root / 'queue'
        (self.queue / 'tickets').mkdir(parents=True)
        self.store.mkdir(mode=0o700)
        self.bin.mkdir()
        (self.store / 'version').write_text('ra-jit store 3\n')
        (self.store / 'lock').touch()
        (self.store / PACK).write_bytes(b'packed')
        (self.store / OPEN).write_bytes(b'open')
        self.marker = self.root / 'stop-called'
        self.cargo_marker = self.root / 'cargo-called'
        (self.bin / 'ps').write_text('''#!/bin/sh\nprintf 'ra-jit daemon HOME=%s RA_JIT_CACHE=%s\\n' "$HOME" "${FAKE_DAEMON_STORE:-$RA_JIT_CACHE}"
''')
        (self.bin / 'ra-jit').write_text('''#!/bin/sh
case "$*" in
  status) if [ "${FAKE_NOT_RUNNING:-0}" = 1 ]; then echo 'daemon: not running'; else echo 'daemon: pid 12345, version test'; fi ;;
  'cache stats') printf 'format: 3\\npack bytes: 6\\nopen bytes: 4\\nlimit bytes: %s\\n' "${FAKE_LIMIT:-100}" ;;
  stop)
    : > "$FAKE_STOP_MARKER"
    rm -f "$RA_JIT_CACHE/$FAKE_PACK" "$RA_JIT_CACHE/$FAKE_OPEN"
    if [ "${FAKE_CHANGE_VERSION:-0}" = 1 ]; then echo 'ra-jit store 4' > "$RA_JIT_CACHE/version"; fi
    if [ -n "${FAKE_EXTRA_BYTES:-}" ]; then dd if=/dev/zero of="$RA_JIT_CACHE/$FAKE_EXTRA_PACK" bs=1 count="$FAKE_EXTRA_BYTES" 2>/dev/null; fi
    exit "${FAKE_STOP_CODE:-0}" ;;
  *) exit 64 ;;
esac
''')
        (self.bin / 'cargo').write_text('''#!/bin/sh
printf '%s\n' "$*" > "$FAKE_CARGO_MARKER"
''')
        for path in self.bin.iterdir(): path.chmod(0o755)
        self.env = dict(os.environ, PATH=str(self.bin)+os.pathsep+os.environ['PATH'],
                        RA_JIT_CACHE=str(self.store), RA_JIT_CACHE_MAX='4G', RA_JIT_HOME=str(self.daemon),
                        HSM_BUILD_QUEUE_DIR=str(self.queue), HSM_BUILD_QUEUE_TICKET='',
                        FAKE_STOP_MARKER=str(self.marker), FAKE_CARGO_MARKER=str(self.cargo_marker),
                        FAKE_PACK=PACK, FAKE_OPEN=OPEN, FAKE_EXTRA_PACK='b' * 64 + '.pack')

    def run_guard(self, *args, **extra):
        return subprocess.run(['python3', str(SCRIPT), *args], env=dict(self.env, **extra),
                              capture_output=True, text=True)

    def test_restores_sealed_and_open_entries_removed_during_stop(self):
        result = self.run_guard('stop')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')
        self.assertEqual((self.store/OPEN).read_bytes(), b'open')
        self.assertTrue(self.marker.exists())
        self.assertEqual(list(self.store.glob('.hearth-rajit-checkpoint-*')), [])

    def test_failed_stop_still_restores_and_preserves_exit_status(self):
        result = self.run_guard('stop', FAKE_STOP_CODE='9')
        self.assertEqual(result.returncode, 9, result.stderr)
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')
        self.assertEqual((self.store/OPEN).read_bytes(), b'open')

    def test_refuses_budget_smaller_than_warm_store_before_stop(self):
        result = self.run_guard('stop', FAKE_LIMIT='2')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_no_daemon_still_refuses_a_too_small_budget(self):
        result = self.run_guard('stop', FAKE_NOT_RUNNING='1', FAKE_LIMIT='2')
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_new_packs_over_budget_retain_checkpoint_until_budget_is_raised(self):
        result = self.run_guard('stop', FAKE_EXTRA_BYTES='100')
        self.assertNotEqual(result.returncode, 0, result.stderr)
        checkpoints = list(self.store.glob('.hearth-rajit-checkpoint-*'))
        self.assertEqual(len(checkpoints), 1, result.stderr)
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')
        recovered = self.run_guard('restore', str(checkpoints[0]), FAKE_LIMIT='1000')
        self.assertEqual(recovered.returncode, 0, recovered.stderr)
        self.assertFalse(checkpoints[0].exists())

    def test_refuses_ambiguous_no_daemon_when_socket_exists(self):
        (self.daemon/'daemon.sock').touch()
        result = self.run_guard('stop', FAKE_NOT_RUNNING='1')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_refuses_to_interrupt_another_queued_build(self):
        ticket = '000000000001-0000000001'
        (self.queue/'tickets'/ticket).write_text(str(os.getpid()) + '\n')
        (self.queue/'slot').symlink_to(ticket)
        result = self.run_guard('stop')
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_allows_the_caller_that_already_owns_the_queue(self):
        ticket = '000000000001-0000000001'
        (self.queue/'tickets'/ticket).write_text(str(os.getpid()) + '\n')
        (self.queue/'slot').symlink_to(ticket)
        result = self.run_guard('stop', HSM_BUILD_QUEUE_TICKET=ticket)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.marker.exists())
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')

    def test_refuses_to_stop_while_collection_lock_is_held(self):
        with (self.store/'lock').open('r+') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            result = self.run_guard('stop')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_refuses_a_daemon_using_another_store_before_stop(self):
        result = self.run_guard('stop', FAKE_DAEMON_STORE=str(self.root/'elsewhere'), FAKE_SECRET='private-test-value')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('private-test-value', result.stdout + result.stderr)
        self.assertFalse(self.marker.exists())
        self.assertTrue((self.store/PACK).exists())

    def test_wrapper_restart_protects_store_before_starting_build(self):
        wrapper = SCRIPT.with_name('ra-jit.sh')
        result = subprocess.run(['bash', str(wrapper), 'restart', '--', 'build', '-p', 'demo'],
                                env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(self.marker.exists())
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')
        self.assertEqual(self.cargo_marker.read_text().strip(), 'ra-jit build -p demo')

    def test_format_change_retains_recoverable_checkpoint(self):
        result = self.run_guard('stop', FAKE_CHANGE_VERSION='1')
        self.assertNotEqual(result.returncode, 0)
        checkpoints=list(self.store.glob('.hearth-rajit-checkpoint-*'))
        self.assertEqual(len(checkpoints), 1, result.stderr)
        self.assertFalse((self.store/PACK).exists())
        (self.store/'version').write_text('ra-jit store 3\n')
        recovered=self.run_guard('restore', str(checkpoints[0]))
        self.assertEqual(recovered.returncode, 0, recovered.stderr)
        self.assertEqual((self.store/PACK).read_bytes(), b'packed')
        self.assertEqual((self.store/OPEN).read_bytes(), b'open')
        self.assertFalse(checkpoints[0].exists())

if __name__ == '__main__': unittest.main()
