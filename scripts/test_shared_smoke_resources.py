"""Shared E2E lifecycle regressions using only local command fixtures."""
from pathlib import Path
import json
import os
import subprocess
import unittest

from test_smoke_resources import SmokeFixture


E2E = Path(__file__).with_name("lib") / "e2e.sh"


class SharedSmokeOwnershipTests(SmokeFixture):
    def setUp(self):
        super().setUp()
        self.work = self.root / "work"
        self.work.mkdir()
        (self.work / "evidence").write_text("keep when cleanup is uncertain")
        self.env.update({
            "WORK": str(self.work),
            "HEARTH_E2E_ROOT": str(self.state),
            "HEARTH_E2E_POOL": self.env["HEARTH_SMOKE_POOL"],
            "HEARTH_E2E_POOL_FILE": str(self.backing),
            "HEARTH_E2E_HOST_BIN": str(self.commands / "host"),
        })
        # Never invoke sudo or host tools, even with a deliberately weakened
        # guard or a baseline script containing hard-coded privileged paths.
        self.command("sudo", '''#!/usr/bin/env python3
import os,sys
from pathlib import Path
root=Path(os.environ['FIXTURE_ROOT']).resolve()
args=sys.argv[1:]
allowed={'python3','zpool','rm','truncate','test','ls','mkdir','cp','touch','chmod'}
if not args or (args[0] not in allowed and args[0]!=str(root/'commands'/'host')):sys.exit(92)
for arg in args[1:]:
    if not arg.startswith('/'):continue
    if args[0]==str(root/'commands'/'host') and arg in ('/fixture/kernel','/fixture/rootfs'):continue
    try:Path(arg).absolute().relative_to(root)
    except ValueError:sys.exit(93)
if args[0]=='python3' and len(args)>2:
    if args[2]==os.environ['HEARTH_E2E_POOL_FILE'] and os.environ.get('RACE_FILE'):
        Path(args[2]).write_text('foreign-backing')
    if args[2]==os.environ['HEARTH_E2E_ROOT'] and os.environ.get('RACE_ROOT') and len(args)==4:
        Path(args[2]).mkdir()
        (Path(args[2])/'foreign').write_text('keep')
os.execvp(args[0],args)
''')
        self.command("dropdb", "#!/bin/sh\nexit 0\n")

    def run_shared(self, body=None, **env):
        if body is None:
            body = 'e2e_setup_host /fixture/kernel /fixture/rootfs'
        return subprocess.run(
            ["bash", "-c", 'set -euo pipefail; source "$1"; trap e2e_on_exit EXIT; ' + body,
             "shared-smoke", str(E2E)],
            env={**self.env, **env}, capture_output=True, text=True, timeout=12,
        )

    def assert_retained(self, result, status=23):
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertTrue(self.state.exists(), result.stderr)
        self.assertTrue(self.backing.exists(), result.stderr)
        self.assertTrue(self.pool.exists(), result.stderr)
        self.assertTrue((self.work / "evidence").exists(), result.stderr)

    def test_resource_collisions_are_refused_without_modification(self):
        for kind in ("state", "backing", "pool"):
            with self.subTest(kind=kind):
                if kind == "state":
                    self.state.mkdir()
                    resource = self.state / "foreign"
                else:
                    resource = self.backing if kind == "backing" else self.pool
                resource.write_text("foreign")
                result = self.run_shared()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertEqual(resource.read_text(), "foreign")
                self.assertFalse(self.started.exists())
                resource.unlink()
                if kind == "state":
                    self.state.rmdir()
                self.work.mkdir(exist_ok=True)

    def test_backing_symlink_is_refused_without_following_it(self):
        target = self.root / "foreign"
        target.write_text("keep")
        self.backing.symlink_to(target)
        result = self.run_shared()
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(target.read_text(), "keep")
        self.assertTrue(self.backing.is_symlink())
        self.assertFalse(self.started.exists())

    def test_failed_inventory_and_admission_do_not_allocate(self):
        for env in ({"FAIL_INVENTORY": "1"}, {"FAIL_CAPACITY": "1"},
                    {"AVAILABLE_KIB": "unknown"}, {"AVAILABLE_KIB": str(16 * 1024**2 - 1)}):
            with self.subTest(env=env):
                self.work.mkdir(exist_ok=True)
                result = self.run_shared(**env)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertFalse(self.state.exists())
                self.assertFalse(self.backing.exists())
                self.assertFalse(self.pool.exists())
                self.assertFalse(self.started.exists())

    def test_failed_pool_allocation_retains_unknown_resources(self):
        result = self.run_shared(FAIL_CREATE="1")
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertTrue(self.state.exists())
        self.assertTrue(self.backing.exists())
        self.assertTrue((self.work / "evidence").exists())
        self.assertFalse(self.started.exists())

    def test_racing_pool_owner_is_not_destroyed(self):
        result = self.run_shared(RACE_POOL="1")
        self.assert_retained(result, status=1)
        self.assertEqual(self.pool.read_text(), "foreign-guid")
        self.assertFalse(self.started.exists())

    def test_racing_backing_owner_is_not_truncated_or_removed(self):
        result = self.run_shared(RACE_FILE="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.backing.read_text(), "foreign-backing")
        self.assertTrue(self.state.exists())
        self.assertTrue(self.work.exists())
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.started.exists())

    def test_racing_root_owner_is_not_removed(self):
        result = self.run_shared(RACE_ROOT="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual((self.state / "foreign").read_text(), "keep")
        self.assertTrue(self.work.exists())
        self.assertFalse(self.started.exists())

    def test_import_failure_cleans_only_proven_owned_resources(self):
        result = self.run_shared()
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertTrue(self.started.exists())
        for resource in (self.state, self.backing, self.pool, self.work):
            self.assertFalse(resource.exists(), str(resource))

    def test_missing_pool_identity_preserves_allocation(self):
        result = self.run_shared(FAIL_GUID="1")
        self.assert_retained(result, status=8)
        self.assertFalse(self.started.exists())

    def test_replaced_pool_identity_is_preserved(self):
        result = self.run_shared(CHANGE_GUID="1")
        self.assert_retained(result)
        self.assertEqual(self.pool.read_text(), "foreign-guid")

    def test_replaced_backing_is_preserved(self):
        result = self.run_shared(REPLACE_BACKING="1")
        self.assert_retained(result)
        self.assertEqual(self.backing.read_text(), "foreign-data")

    def test_changed_owner_is_preserved(self):
        result = self.run_shared(CHANGE_OWNER="1")
        self.assert_retained(result)
        self.assertEqual((self.state / ".hearth-smoke-owner").read_text(), "foreign-owner")

    def test_helper_intent_is_preserved(self):
        result = self.run_shared(INCOMPLETE_HELPER="file")
        self.assert_retained(result)
        self.assertEqual((self.state / "filesystem-incomplete.json").read_text(),
                         "incomplete helper intent")

    def test_broken_helper_intent_link_is_preserved(self):
        result = self.run_shared(INCOMPLETE_HELPER="symlink")
        self.assert_retained(result)
        self.assertTrue((self.state / "filesystem-incomplete.json").is_symlink())

    def test_helper_intent_appearing_during_stop_blocks_destroy(self):
        result = self.run_shared(HELPER_DURING_STOP="1")
        self.assert_retained(result)
        self.assertTrue((self.state / "filesystem-incomplete.json").exists())

    def test_ownership_change_during_stop_blocks_destroy(self):
        result = self.run_shared(CHANGE_DURING_STOP="1")
        self.assert_retained(result)
        self.assertEqual((self.state / ".hearth-smoke-owner").read_text(), "foreign-owner")

    def test_stop_failure_preserves_resources_and_original_failure(self):
        result = self.run_shared(FAIL_STOP="1")
        self.assert_retained(result)
        self.assertTrue((self.state / "machines" / "alpha").exists())

    def test_destroy_failure_preserves_resources_and_original_failure(self):
        result = self.run_shared(FAIL_DESTROY="1")
        self.assert_retained(result)

    def test_incomplete_cleanup_turns_success_into_failure(self):
        result = self.run_shared(IMPORT_STATUS="0", FAIL_STOP="1")
        self.assert_retained(result, status=1)

    def test_destroy_failure_turns_success_into_failure(self):
        result = self.run_shared(IMPORT_STATUS="0", FAIL_DESTROY="1")
        self.assert_retained(result, status=1)

    def test_term_preserves_signal_status_after_safe_cleanup(self):
        result = self.run_shared(TERMINATE_SMOKE="1")
        self.assertEqual(result.returncode, 143, result.stderr)
        for resource in (self.state, self.backing, self.pool, self.work):
            self.assertFalse(resource.exists(), str(resource))

    def test_default_resource_names_are_fresh_for_each_invocation(self):
        env = dict(self.env)
        for key in ("HEARTH_E2E_ROOT", "HEARTH_E2E_POOL", "HEARTH_E2E_POOL_FILE"):
            env.pop(key)
        names = []
        for _ in range(2):
            result = subprocess.run(
                ["bash", "-c", 'source "$1"; printf "%s\\n" "$E2E_HROOT" "$E2E_HPOOL" "$E2E_HPOOL_FILE"',
                 "shared-smoke", str(E2E)], env=env, capture_output=True, text=True, timeout=12,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            names.append(result.stdout.splitlines())
        self.assertEqual(len(names[0]), 3)
        self.assertTrue(all(a != b for a, b in zip(*names)))

    def test_control_config_uses_selected_host_wrapper_and_explicit_override(self):
        self.command("createdb", "#!/bin/sh\nexit 0\n")
        self.command("control", "#!/bin/sh\nexit 0\n")
        self.command("curl", "#!/bin/sh\nprintf 401\n")
        wrapper = self.env["HEARTH_E2E_HOST_BIN"]
        for argument, expected in (
            ("", wrapper),
            ('"$E2E_HH"', f"{wrapper} --root {self.state} --pool {self.env['HEARTH_E2E_POOL']}"),
        ):
            with self.subTest(argument=argument):
                self.work.mkdir(exist_ok=True)
                result = self.run_shared(
                    'HC="$FIXTURE_ROOT/commands/control"; E2E_CLIENT_SECRET=fixture; '
                    f'e2e_start_control fixture {argument}; '
                    'cp "$WORK/control.toml" "$FIXTURE_ROOT/observed.toml"'
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                fields = dict(
                    line.split(" = ", 1)
                    for line in (self.root / "observed.toml").read_text().splitlines()
                    if " = " in line
                )
                self.assertEqual(json.loads(fields["hearth_host_bin"]), expected)
                self.assertFalse(self.started.exists(), "config generation invoked the host")

    def prepare_keys(self):
        keys = self.root / "authorized_keys"
        keys.write_text("existing-key\n")
        keys.chmod(0o600)
        (self.work / "enrollment.key").write_text("fixture-owned-key\n")
        return keys

    def test_key_cleanup_restores_unchanged_snapshot(self):
        keys = self.prepare_keys()
        result = self.run_shared('E2E_AK="$FIXTURE_ROOT/authorized_keys"; '
                                 'E2E_KEY_ATTEMPTED=1; e2e_authorized_keys install')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(keys.read_text(), "existing-key\n")
        self.assertFalse(self.work.exists())

    def test_new_key_file_is_removed_only_when_unchanged(self):
        (self.work / "enrollment.key").write_text("fixture-owned-key\n")
        result = self.run_shared('E2E_AK="$FIXTURE_ROOT/authorized_keys"; '
                                 'E2E_KEY_ATTEMPTED=1; e2e_authorized_keys install')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / "authorized_keys").exists())
        self.assertFalse(self.work.exists())

    def test_concurrent_key_append_is_not_overwritten(self):
        keys = self.prepare_keys()
        result = self.run_shared('E2E_AK="$FIXTURE_ROOT/authorized_keys"; '
                                 'E2E_KEY_ATTEMPTED=1; e2e_authorized_keys install; '
                                 'printf "concurrent-key\\n" >> "$E2E_AK"')
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(keys.read_text(), "existing-key\nfixture-owned-key\nconcurrent-key\n")
        self.assertTrue((self.work / "authorized_keys.json").exists())

    def test_key_inode_replacement_with_same_bytes_is_preserved(self):
        keys = self.prepare_keys()
        result = self.run_shared('E2E_AK="$FIXTURE_ROOT/authorized_keys"; '
                                 'E2E_KEY_ATTEMPTED=1; e2e_authorized_keys install; '
                                 'cp "$E2E_AK" "$FIXTURE_ROOT/replacement"; '
                                 'mv "$FIXTURE_ROOT/replacement" "$E2E_AK"')
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(keys.read_text(), "existing-key\nfixture-owned-key\n")
        self.assertTrue(self.work.exists())

    def test_key_uncertainty_also_retains_host_resources(self):
        keys = self.prepare_keys()
        result = self.run_shared('e2e_setup_host /fixture/kernel /fixture/rootfs; '
                                 'E2E_AK="$FIXTURE_ROOT/authorized_keys"; '
                                 'E2E_KEY_ATTEMPTED=1; e2e_authorized_keys install; '
                                 'printf "concurrent-key\\n" >> "$E2E_AK"', IMPORT_STATUS="0")
        self.assert_retained(result, status=1)
        self.assertTrue(keys.read_text().endswith("concurrent-key\n"))


if __name__ == "__main__":
    unittest.main()
