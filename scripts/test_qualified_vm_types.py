"""Tests for scripts/qualified_vm_types.py through its command line: `match`,
which gate-host-preflight.sh runs, against temporary registries, and `check`,
the commit-time guard, against scratch git repositories. No root, VM or
network is used."""
from pathlib import Path
import copy
import json
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
TOOL = ROOT / "scripts" / "qualified_vm_types.py"
REGISTRY = "docs/verification/qualified-vm-types.json"
# A tracked file of this repository, standing in for a gate run's log.
EVIDENCE = "docs/verification/real-stack-gate-2026-11-23/README.md"
ENTRY = {
    "provider": "Example Cloud",
    "vm_type": "e8-16",
    "location": "us-east",
    "virt": "kvm",
    "sys_vendor": "Example",
    "product_name": "Example VM",
    "vcpus": 8,
    "memory_mib_min": 15800,
    "evidence": EVIDENCE,
}
HOST = {"virt": "kvm", "sys-vendor": "Example", "product-name": "Example VM",
        "vcpus": "8", "memory-mib": "16000"}


def run(*args, cwd=None):
    return subprocess.run(
        [sys.executable, str(TOOL), *args], capture_output=True, text=True,
        check=False, cwd=cwd, timeout=60,
    )


class Match(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hearth-vm-types-")
        self.addCleanup(self.temporary.cleanup)
        self.registry = Path(self.temporary.name) / "registry.json"

    def match(self, types, name="e8-16", root=ROOT, candidate=False, **host):
        self.registry.write_text(json.dumps({"types": types}), encoding="utf-8")
        values = {**HOST, **host}
        args = ["match", "--registry", str(self.registry), "--root", str(root), "--id", name]
        for flag, value in values.items():
            args += [f"--{flag}", value]
        if candidate:
            args.append("--candidate")
        return run(*args)

    def test_a_registered_type_that_matches_passes(self):
        result = self.match({"e8-16": ENTRY})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("e8-16 matches its registry entry", result.stdout)

    def test_a_host_that_differs_from_its_entry_fails(self):
        cases = {
            "virt": {"virt": "google"},
            "sys_vendor": {"sys-vendor": "Other"},
            "product_name": {"product-name": "Other VM"},
            "vcpus": {"vcpus": "4"},
            "memory": {"memory-mib": "15799"},
        }
        for field, host in cases.items():
            with self.subTest(field=field):
                result = self.match({"e8-16": ENTRY}, **host)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("this host does not match e8-16", result.stdout)
                self.assertIn(field, result.stdout, f"the {field} difference must be named")

    def test_a_registered_type_needs_its_evidence_in_the_tree(self):
        with tempfile.TemporaryDirectory(prefix="hearth-vm-types-root-") as empty:
            result = self.match({"e8-16": ENTRY}, root=empty)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(f"e8-16's evidence {EVIDENCE} is missing from this tree", result.stdout)

    def test_an_unregistered_type_passes_only_as_a_candidate(self):
        refused = self.match({}, name="new-type")
        self.assertEqual(refused.returncode, 1, refused.stdout)
        self.assertIn("new-type is not a qualified nested VM type", refused.stdout)
        candidate = self.match({}, name="new-type", candidate=True)
        self.assertEqual(candidate.returncode, 0, candidate.stdout)
        self.assertIn("candidate nested VM type new-type under kvm", candidate.stdout)
        self.assertIn("qualifies nothing", candidate.stdout)

    def test_a_registered_type_cannot_run_as_a_candidate(self):
        # Otherwise --candidate would hide a host that no longer matches its entry.
        result = self.match({"e8-16": ENTRY}, candidate=True, virt="google")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("already a qualified VM type", result.stdout)

    def test_a_malformed_registry_fails_closed(self):
        def entry(**over):
            changed = copy.deepcopy(ENTRY)
            changed.update(over)
            return changed

        missing = copy.deepcopy(ENTRY)
        del missing["location"]
        cases = {
            "not JSON": "{",
            "extra top-level key": json.dumps({"types": {}, "more": 1}),
            "missing field": json.dumps({"types": {"e8-16": missing}}),
            "zero vCPUs": json.dumps({"types": {"e8-16": entry(vcpus=0)}}),
            "boolean vCPUs": json.dumps({"types": {"e8-16": entry(vcpus=True)}}),
            "empty vendor": json.dumps({"types": {"e8-16": entry(sys_vendor=" ")}}),
            "no virtualization": json.dumps({"types": {"e8-16": entry(virt="none")}}),
            "evidence outside": json.dumps({"types": {"e8-16": entry(evidence="README.md")}}),
            "evidence climbing": json.dumps(
                {"types": {"e8-16": entry(evidence="docs/verification/../../README.md")}}
            ),
            "upper-case id": json.dumps({"types": {"E8": ENTRY}}),
        }
        for case, text in cases.items():
            with self.subTest(case=case):
                self.registry.write_text(text, encoding="utf-8")
                result = run("match", "--registry", str(self.registry), "--root", str(ROOT),
                             "--id", "e8-16", "--virt", "kvm")
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertTrue(result.stdout.startswith("registry "), result.stdout)

    def test_the_repository_registry_is_well_formed(self):
        result = run("match", "--registry", str(ROOT / REGISTRY), "--root", str(ROOT),
                     "--id", "no-such-type", "--virt", "kvm")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("not a qualified nested VM type", result.stdout)


class Check(unittest.TestCase):
    """The commit-time guard reads the index, so staged files count."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hearth-vm-types-git-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)

    def stage(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
        subprocess.run(["git", "add", "--", path], cwd=self.root, check=True)

    def check(self):
        return run("check", "--root", str(self.root))

    def test_no_registry_needs_nothing(self):
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_evidence_staged_with_its_entry_passes(self):
        self.stage(EVIDENCE, "gate log\n")
        self.stage(REGISTRY, json.dumps({"types": {"e8-16": ENTRY}}))
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_evidence_left_out_of_the_commit_fails(self):
        # The file exists, but is not staged: it would not be committed.
        (self.root / EVIDENCE).parent.mkdir(parents=True)
        (self.root / EVIDENCE).write_text("gate log\n", encoding="utf-8")
        self.stage(REGISTRY, json.dumps({"types": {"e8-16": ENTRY}}))
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"e8-16's evidence {EVIDENCE} is not committed with it", result.stdout)

    def test_a_malformed_staged_registry_fails(self):
        self.stage(REGISTRY, json.dumps({"types": {"e8-16": {"virt": "kvm"}}}))
        result = self.check()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("needs exactly", result.stdout)


if __name__ == "__main__":
    unittest.main()
