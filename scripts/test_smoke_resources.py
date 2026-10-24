"""Public smoke CLI ownership tests; no ZFS, privileged account or VM is used."""
from pathlib import Path
from datetime import datetime
import re
import shutil
import os
import subprocess
import tempfile
import textwrap
import unittest

SMOKE = Path(__file__).with_name("smoke-slice1.sh")


class SmokeFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hearth-smoke-boundary-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.commands = self.root / "commands"
        self.commands.mkdir()
        self.state = self.root / "state"
        self.backing = self.root / "backing.img"
        self.pool = self.root / "pool"
        self.started = self.root / "host-started"
        self.env = {
            **os.environ,
            "PATH": str(self.commands) + os.pathsep + os.environ["PATH"],
            "TMPDIR": str(self.root),
            "HEARTH_SMOKE_ROOT": str(self.state),
            "HEARTH_SMOKE_POOL": "hearthsmokefixture",
            "HEARTH_SMOKE_POOL_FILE": str(self.backing),
            "FIXTURE_ROOT": str(self.root),
        }
        self.command("id", "#!/bin/sh\necho 0\n")
        self.command("ssh-keygen", '''#!/usr/bin/env python3
import os,sys,subprocess,shutil
from pathlib import Path
real=os.environ.get('REAL_KEYGEN')
if not real:sys.exit(0)
args=sys.argv[1:]
result=subprocess.run([real,*args])
if result.returncode:sys.exit(result.returncode)
if '-s' in args:
    source=Path(args[-1]).with_name(Path(args[-1]).stem+'-cert.pub')
    saved=Path(os.environ['FIXTURE_ROOT'])/'certificates'
    saved.mkdir(exist_ok=True)
    shutil.copyfile(source,saved/source.name)
''')
        self.command("truncate", "#!/bin/sh\nexit 0\n")
        self.command("df", '''#!/usr/bin/env python3
import os,sys
if os.environ.get('FAIL_CAPACITY'):sys.exit(8)
print('Filesystem 1024-blocks Used Available Capacity Mounted on')
print('/fixture 67108864 0 '+os.environ.get('AVAILABLE_KIB','33554432')+' 0% /fixture')
''')
        self.command("zpool", '''#!/usr/bin/env python3
import os,sys
from pathlib import Path
root=Path(os.environ['FIXTURE_ROOT']); pool=root/'pool'; args=sys.argv[1:]
if args[0]=='list':
    if os.environ.get('FAIL_INVENTORY'):
        sys.exit(9)
    if '-H' in args:
        if pool.exists(): print(os.environ['HEARTH_SMOKE_POOL'])
        sys.exit(0)
    sys.exit(0 if pool.exists() else 1)
if args[0]=='create':
    if os.environ.get('FAIL_CREATE'):sys.exit(17)
    if os.environ.get('RACE_POOL'):
        pool.write_text('foreign-guid');sys.exit(1)
    if pool.exists(): sys.exit(1)
    pool.write_text('owned-guid');sys.exit(0)
if args[0]=='get':
    if os.environ.get('FAIL_GUID'):sys.exit(8)
    print(pool.read_text());sys.exit(0)
if args[0]=='destroy':
    if os.environ.get('FAIL_DESTROY'):sys.exit(6)
    pool.unlink();sys.exit(0)
sys.exit(7)
''')
        self.command("host", '''#!/usr/bin/env python3
import os,sys
from pathlib import Path
root=Path(os.environ['FIXTURE_ROOT']);(root/'host-started').touch()
args=sys.argv[1:]
while args and args[0] in ('--root','--pool'):
    args=args[2:]
if os.environ.get('TERMINATE_SMOKE'):
    import signal
    os.kill(os.getppid(),signal.SIGTERM)
    sys.exit(99)
if args[:2]==['machine','stop']:
    if os.environ.get('HELPER_DURING_STOP'):
        (root/'state'/'filesystem-incomplete.json').write_text('incomplete helper intent')
    if os.environ.get('CHANGE_DURING_STOP'):
        (root/'state'/'.hearth-smoke-owner').write_text('foreign-owner')
    sys.exit(27 if os.environ.get('FAIL_STOP') else 0)
if os.environ.get('FAIL_STOP') or os.environ.get('CHANGE_DURING_STOP') or os.environ.get('HELPER_DURING_STOP'):
    (root/'state'/'machines'/'alpha').mkdir(parents=True)
if os.environ.get('INCOMPLETE_HELPER'):
    intent=root/'state'/'filesystem-incomplete.json'
    if os.environ['INCOMPLETE_HELPER']=='symlink':intent.symlink_to(root/'missing-intent')
    else:intent.write_text('incomplete helper intent')
if os.environ.get('REPLACE_BACKING'):
    replacement=root/'replacement.img'
    replacement.write_text('foreign-data')
    replacement.replace(root/'backing.img')
if os.environ.get('CHANGE_OWNER') and (root/'state').is_dir():
    (root/'state'/'.hearth-smoke-owner').write_text('foreign-owner')
if os.environ.get('CHANGE_GUID'):
    (root/'pool').write_text('foreign-guid')
print('scripted import refusal',file=sys.stderr)
sys.exit(int(os.environ.get('IMPORT_STATUS','23')))
''')
        # The baseline's hard-coded /var/lib paths must never be removed by a test.
        self.command("rm", '''#!/usr/bin/env python3
import os,sys,shutil
from pathlib import Path
root=Path(os.environ['FIXTURE_ROOT']).resolve()
for arg in sys.argv[1:]:
    if arg.startswith('-'):continue
    path=Path(arg)
    try:path.absolute().relative_to(root)
    except ValueError:continue
    if path.is_symlink() or path.is_file():path.unlink()
    elif path.is_dir():shutil.rmtree(path)
''')

    def command(self, name, source):
        path = self.commands / name
        path.write_text(textwrap.dedent(source))
        path.chmod(0o755)

class SmokeOwnershipTests(SmokeFixture):
    def run_smoke(self, *args, **env):
        return subprocess.run(
            ["bash", str(SMOKE), "--hearth-host", str(self.commands / "host"),
             "--kernel", "/fixture/kernel", "--rootfs-squashfs", "/fixture/rootfs", *args],
            env={**self.env, **env}, capture_output=True, text=True, timeout=12,
        )

    def test_preexisting_pool_is_refused_and_preserved(self):
        self.pool.write_text("foreign-guid")
        result = self.run_smoke()
        self.assertTrue(self.pool.exists(), "the smoke destroyed a pre-existing pool")
        self.assertEqual(self.pool.read_text(), "foreign-guid")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists(), "host operations ran after collision")

    def test_preexisting_state_is_refused_before_any_host_operation(self):
        self.state.mkdir()
        (self.state / "history").write_text("keep")
        result = self.run_smoke()
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists())
        self.assertEqual((self.state / "history").read_text(), "keep")
        self.assertFalse(self.pool.exists())

    def test_backing_symlink_is_refused_without_touching_target(self):
        target = self.root / "preserve"
        target.write_text("keep")
        self.backing.symlink_to(target)
        result = self.run_smoke()
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(target.read_text(), "keep")
        self.assertTrue(self.backing.is_symlink())
        self.assertFalse(self.started.exists())

    def test_unknown_pool_inventory_is_not_treated_as_absent(self):
        result = self.run_smoke(FAIL_INVENTORY="1")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.state.exists())

    def test_pool_created_by_competing_owner_is_preserved(self):
        result = self.run_smoke(RACE_POOL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.pool.exists(), "failed creation destroyed another owner's pool")
        self.assertEqual(self.pool.read_text(), "foreign-guid")
        self.assertFalse(self.started.exists())

    def test_owned_pool_is_cleaned_after_import_failure(self):
        result = self.run_smoke()
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.started.exists())
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.backing.exists())
        self.assertFalse(self.state.exists())

    def test_missing_pool_identity_preserves_resources_for_reconciliation(self):
        result = self.run_smoke(FAIL_GUID="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.pool.exists(), "pool without recorded GUID was destroyed")
        self.assertTrue(self.backing.exists())
        self.assertTrue(self.state.exists())
        self.assertFalse(self.started.exists())

    def test_changed_state_ownership_blocks_destructive_cleanup(self):
        result = self.run_smoke(CHANGE_OWNER="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.pool.exists(), "foreign state ownership was ignored")
        self.assertTrue(self.backing.exists())
        self.assertEqual((self.state / ".hearth-smoke-owner").read_text(), "foreign-owner")

    def test_changed_pool_guid_blocks_destructive_cleanup(self):
        result = self.run_smoke(CHANGE_GUID="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(self.pool.exists(), "changed pool identity was destroyed")
        self.assertEqual(self.pool.read_text(), "foreign-guid")
        self.assertTrue(self.backing.exists())
        self.assertTrue(self.state.exists())

    def test_pool_destroy_failure_preserves_backing_and_state(self):
        result = self.run_smoke(FAIL_DESTROY="1")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists())
        self.assertTrue(self.backing.exists())
        self.assertTrue(self.state.exists())
        self.assertIn("cleanup incomplete", result.stderr)

    def test_replaced_backing_file_is_preserved(self):
        result = self.run_smoke(REPLACE_BACKING="1")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "pool backing identity changed before cleanup")
        self.assertEqual(self.backing.read_text(), "foreign-data")
        self.assertTrue(self.state.exists())

    def test_uncertain_guest_stop_preserves_pool_and_state(self):
        result = self.run_smoke(FAIL_STOP="1")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "guest stop failed but its pool was destroyed")
        self.assertTrue(self.backing.exists())
        self.assertTrue((self.state / "machines" / "alpha").is_dir())
        self.assertIn("guest stop is uncertain", result.stderr)

    def test_ownership_change_during_stop_preserves_pool(self):
        result = self.run_smoke(CHANGE_DURING_STOP="1")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "ownership changed during stop but pool was destroyed")
        self.assertTrue(self.backing.exists())
        self.assertEqual((self.state / ".hearth-smoke-owner").read_text(), "foreign-owner")

    def test_issued_certificate_intervals_do_not_exceed_five_minutes(self):
        result = self.run_smoke(REAL_KEYGEN=shutil.which("ssh-keygen"))
        self.assertEqual(result.returncode, 23, result.stderr)
        certificates = list((self.root / "certificates").glob("*-cert.pub"))
        for certificate in certificates:
            with self.subTest(certificate=certificate.name):
                inspected = subprocess.run(
                    [shutil.which("ssh-keygen"), "-L", "-f", str(certificate)],
                    capture_output=True, text=True, check=True,
                ).stdout
                validity = re.search(r"Valid: from (\S+) to (\S+)", inspected)
                self.assertIsNotNone(validity, inspected)
                start, end = map(datetime.fromisoformat, validity.groups())
                seconds = (end - start).total_seconds()
                self.assertGreater(seconds, 0)
                self.assertLessEqual(seconds, 300, inspected)
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.backing.exists())
        self.assertFalse(self.state.exists())
        self.assertFalse(list(self.root.glob("tmp.*")), "private signing keys survived cleanup")

    def test_low_capacity_refuses_allocation(self):
        # An 8 GiB file pool must leave the documented 8 GiB image-work reserve.
        result = self.run_smoke(AVAILABLE_KIB=str(16 * 1024**2 - 1))
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.state.exists())
        self.assertFalse(self.backing.exists())
        self.assertFalse(self.pool.exists())
        self.assertIn("capacity", result.stderr)

    def test_unknown_capacity_refuses_allocation(self):
        result = self.run_smoke(FAIL_CAPACITY="1")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.state.exists())
        self.assertFalse(self.pool.exists())
        self.assertIn("capacity", result.stderr)

    def test_malformed_capacity_refuses_allocation(self):
        result = self.run_smoke(AVAILABLE_KIB="unknown")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertFalse(self.started.exists())
        self.assertFalse(self.state.exists())
        self.assertFalse(self.pool.exists())
        self.assertIn("capacity", result.stderr)

    def test_term_cleans_proven_owned_resources(self):
        result = self.run_smoke(TERMINATE_SMOKE="1")
        self.assertEqual(result.returncode, 143, result.stderr)
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.backing.exists())
        self.assertFalse(self.state.exists())
        self.assertFalse(list(self.root.glob("tmp.*")))

    def test_keep_preserves_resources_but_removes_signing_keys(self):
        result = self.run_smoke("--keep", REAL_KEYGEN=shutil.which("ssh-keygen"))
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists())
        self.assertTrue(self.backing.exists())
        self.assertTrue(self.state.exists())
        self.assertFalse(list(self.root.glob("tmp.*")), "--keep retained private signing keys")
        self.assertIn("retained smoke resources", result.stderr)

    def test_incomplete_filesystem_helper_preserves_pool_and_intent(self):
        result = self.run_smoke(INCOMPLETE_HELPER="file")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "incomplete filesystem helper lost its pool")
        self.assertTrue(self.backing.exists())
        self.assertEqual((self.state / "filesystem-incomplete.json").read_text(),
                         "incomplete helper intent")

    def test_broken_helper_intent_link_is_not_treated_as_absent(self):
        result = self.run_smoke(INCOMPLETE_HELPER="symlink")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "invalid helper intent was silently ignored")
        self.assertTrue(self.backing.exists())
        self.assertTrue((self.state / "filesystem-incomplete.json").is_symlink())

    def test_helper_uncertainty_during_stop_preserves_pool(self):
        result = self.run_smoke(HELPER_DURING_STOP="1")
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.pool.exists(), "helper became uncertain during cleanup")
        self.assertTrue(self.backing.exists())
        self.assertEqual((self.state / "filesystem-incomplete.json").read_text(),
                         "incomplete helper intent")


if __name__ == "__main__":
    unittest.main()
