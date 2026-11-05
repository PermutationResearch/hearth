"""Exercise the actual generated Nix runner check without building an image."""
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
NIX = shutil.which("nix") or "/nix/var/nix/profiles/default/bin/nix"
RUNNER = os.environ.get("HEARTH_TEST_RUNNER")
FLAKE = os.environ.get("HEARTH_TEST_NIX_FLAKE", str(ROOT / "images/nixos"))


@unittest.skipUnless(RUNNER and Path(NIX).exists(), "requires Nix and HEARTH_TEST_RUNNER")
class ScriptedRunnerValidationTest(unittest.TestCase):
    def build_command(self, runner, system):
        env = os.environ | {"CHECK_FLAKE": FLAKE, "CHECK_RUNNER": str(runner), "CHECK_SYSTEM": system}
        expression = '''let f = builtins.getFlake ("path:" + builtins.getEnv "CHECK_FLAKE");
          in (f.lib.scriptedRunner { system = builtins.getEnv "CHECK_SYSTEM";
            runner = builtins.path { path = builtins.getEnv "CHECK_RUNNER"; name = "runner"; }; }).drvPath'''
        command = [NIX, "--extra-experimental-features", "nix-command flakes"]
        drv = subprocess.run(command + ["eval", "--offline", "--impure", "--raw", "--expr", expression],
                             env=env, capture_output=True, text=True, check=True).stdout.strip()
        result = subprocess.run(command + ["derivation", "show", drv], env=env,
                                capture_output=True, text=True, check=True)
        metadata = json.loads(result.stdout)
        derivations = metadata.get("derivations", metadata)
        return next(iter(derivations.values()))["env"]["buildCommand"]

    def execute(self, command, directory, description=None):
        fakebin = directory / "bin"
        fakebin.mkdir(exist_ok=True)
        install = fakebin / "install"
        install.write_text('#!/bin/sh\nmkdir -p "$(dirname "$3")"\ncp "$2" "$3"\nchmod 555 "$3"\n')
        install.chmod(0o755)
        env = os.environ | {"out": str(directory / "out"), "PATH": f"{fakebin}:{os.environ['PATH']}"}
        if description is not None:
            file = fakebin / "file"
            file.write_text('#!/bin/sh\nprintf "%s\\n" "$TEST_FILE_DESCRIPTION"\n')
            file.chmod(0o755)
            env["TEST_FILE_DESCRIPTION"] = description
        return subprocess.run(["bash", "-e", "-c", command], env=env, capture_output=True, text=True)

    def test_runner_architecture_static_and_format(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runner = Path(RUNNER)
            arm = self.build_command(runner, "aarch64-linux")
            valid = self.execute(arm, root)
            self.assertEqual(valid.returncode, 0, valid.stderr)
            self.assertEqual((root / "out/bin/hearth-script").read_bytes(), runner.read_bytes())
            wrong_arch = self.execute(self.build_command(runner, "x86_64-linux"), root)
            self.assertNotEqual(wrong_arch.returncode, 0)
            self.assertIn("x86-64 ELF", wrong_arch.stderr)
            x86 = bytearray(runner.read_bytes())
            struct.pack_into("<H", x86, 18, 62)
            x86_runner = root / "x86-header"
            x86_runner.write_bytes(x86)
            accepted_x86 = self.execute(self.build_command(x86_runner, "x86_64-linux"), root)
            self.assertEqual(accepted_x86.returncode, 0, accepted_x86.stderr)
            not_elf = root / "not-elf"
            not_elf.write_text("not a runner")
            invalid = self.execute(self.build_command(not_elf, "aarch64-linux"), root)
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("ELF executable", invalid.stderr)
            dynamic = self.execute(arm, root, "ELF 64-bit LSB executable, ARM aarch64, version 1 (SYSV), dynamically linked")
            self.assertNotEqual(dynamic.returncode, 0)
            self.assertIn("statically linked", dynamic.stderr)
            pie = self.execute(arm, root, "ELF 64-bit LSB pie executable, ARM aarch64, version 1 (SYSV), static-pie linked")
            self.assertEqual(pie.returncode, 0, pie.stderr)

    def test_interpreter_is_rejected_even_if_file_reports_static(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            data = bytearray(Path(RUNNER).read_bytes())
            phoff = struct.unpack_from("<Q", data, 32)[0]
            phentsize = struct.unpack_from("<H", data, 54)[0]
            entry = phoff + 2 * phentsize
            interpreter = b"/lib/ld-linux-aarch64.so.1\0"
            struct.pack_into("<I", data, entry, 3)
            struct.pack_into("<Q", data, entry + 8, len(data))
            struct.pack_into("<Q", data, entry + 32, len(interpreter))
            data.extend(interpreter)
            runner = root / "with-interpreter"
            runner.write_bytes(data)
            result = self.execute(self.build_command(runner, "aarch64-linux"), root)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("interpreter", result.stderr)


if __name__ == "__main__":
    unittest.main()
