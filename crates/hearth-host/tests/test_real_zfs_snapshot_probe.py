#!/usr/bin/env python3
"""Qualification preflight must distinguish unavailable ZFS from a pass."""
from pathlib import Path
import subprocess
import sys
import unittest

PROBE = Path(__file__).with_name("real_zfs_snapshot_probe.py")


class RealZfsProbePreflightTests(unittest.TestCase):
    def run_probe(self, setup):
        script = (
            "import os, pathlib, runpy, shutil, subprocess, types\n"
            + setup + "\n"
            + f"runpy.run_path({str(PROBE)!r}, run_name='__main__')\n"
        )
        return subprocess.run([sys.executable, "-c", script], text=True, capture_output=True)

    def test_missing_zfs_tool_is_a_skip_not_a_pass(self):
        result = self.run_probe("os.geteuid=lambda: 0\npathlib.Path.is_file=lambda self: True\nshutil.which=lambda name: None")
        self.assertEqual(result.returncode, 77, result.stderr)
        self.assertIn("HEARTH_REAL_ZFS_UNAVAILABLE missing=zpool", result.stdout)
        self.assertNotIn("HEARTH_REAL_ZFS_PASS", result.stdout)

    def test_unloadable_zfs_module_is_a_skip_not_a_pass(self):
        result = self.run_probe(
            "os.geteuid=lambda: 0\npathlib.Path.is_file=lambda self: True\n"
            "shutil.which=lambda name: '/mock/tool'\n"
            "subprocess.run=lambda *a, **k: types.SimpleNamespace(returncode=1, stderr='no module')"
        )
        self.assertEqual(result.returncode, 77, result.stderr)
        self.assertIn("HEARTH_REAL_ZFS_UNAVAILABLE module=no module", result.stdout)
        self.assertNotIn("HEARTH_REAL_ZFS_PASS", result.stdout)

    def test_unmarked_guest_is_an_error(self):
        result = self.run_probe("os.geteuid=lambda: 1000")
        self.assertEqual(result.returncode, 1)
        self.assertIn("HEARTH_REAL_ZFS_FAIL", result.stdout)
        self.assertNotIn("HEARTH_REAL_ZFS_PASS", result.stdout)


if __name__ == "__main__":
    unittest.main()
