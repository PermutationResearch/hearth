import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/build-script-runner.sh"


class BuildScriptRunnerTest(unittest.TestCase):
    def test_packages_selected_linux_runner_at_fixed_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fakebin = root / "fakebin"
            fakebin.mkdir()
            cargo = fakebin / "cargo"
            cargo.write_text(
                '#!/bin/sh\nprintf "%s\\n" "$@" > "$CAPTURE"\n'
                'mkdir -p "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release"\n'
                'printf runner > "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/hearth-script-experiment"\n'
            )
            cargo.chmod(0o755)
            env = os.environ | {
                "PATH": f"{fakebin}:{os.environ['PATH']}",
                "CARGO_TARGET_DIR": str(root / "target"),
                "CAPTURE": str(root / "arguments"),
            }
            result = subprocess.run(
                ["bash", str(SCRIPT), "aarch64", "package"],
                cwd=root, env=env, text=True, capture_output=True, check=True,
            )
            runner = root / "package/bin/hearth-script"
            self.assertEqual(runner.read_text(), "runner")
            self.assertEqual(runner.stat().st_mode & 0o777, 0o555)
            self.assertEqual(Path(result.stdout.strip()).resolve(), runner.resolve())
            args = (root / "arguments").read_text().splitlines()
            self.assertIn("--locked", args)
            self.assertIn("aarch64-unknown-linux-musl", args)

    def test_rejects_unknown_architecture_without_invoking_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            fakebin = Path(tmp) / "fakebin"
            fakebin.mkdir()
            cargo = fakebin / "cargo"
            cargo.write_text('#!/bin/sh\ntouch "$CAPTURE"\nexit 1\n')
            cargo.chmod(0o755)
            capture = Path(tmp) / "called"
            env = os.environ | {
                "PATH": f"{fakebin}:{os.environ['PATH']}",
                "CAPTURE": str(capture),
            }
            result = subprocess.run(
                ["bash", str(SCRIPT), "arm", str(Path(tmp) / "out")],
                env=env, text=True, capture_output=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertFalse(capture.exists())
            self.assertFalse((Path(tmp) / "out").exists())


if __name__ == "__main__":
    unittest.main()
