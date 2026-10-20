"""The .gitleaks.toml allowlists hide only the reviewed false positives.

Copies of the allowlisted files must scan clean, and real-shaped fake
credentials planted inside those same files must still be found. The fakes are
built at run time, so this file itself holds nothing gitleaks would flag.
Needs the gitleaks binary; no network.
"""
from pathlib import Path
import json
import random
import shutil
import string
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
CONFIG = ROOT / ".gitleaks.toml"

# One file per allowlist, each holding a reviewed false positive today.
ALLOWLISTED = [
    "docs/verification/usage-accounting-2026-10-19/final/source-manifest.json",
    "docs/fixtures/slice-3-piece-0/requests.json",
    "crates/hearth-control/tests/common/idp.rs",
    "crates/hearth-host/src/filesystem/worker.rs",
    "crates/hearth-host/src/bin/hearth-fs-worker.rs",
    "crates/hearth-control/tests/web_auth.rs",
    "web/console/tests/format.test.ts",
]


def fake(rng, alphabet, n):
    return "".join(rng.choice(alphabet) for _ in range(n))


def scan(tree):
    report = tree / "report.json"
    subprocess.run(
        ["gitleaks", "dir", "--config", str(CONFIG), "--no-banner", "--redact",
         "--report-format", "json", "--report-path", str(report), "."],
        cwd=tree, capture_output=True, text=True, check=False,
    )
    return {(f["RuleID"], f["File"].lstrip("./")) for f in json.loads(report.read_text())}


@unittest.skipIf(shutil.which("gitleaks") is None, "gitleaks is not installed")
class GitleaksConfigTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="hearth-gitleaks-")
        self.addCleanup(temporary.cleanup)
        self.tree = Path(temporary.name)
        for rel in ALLOWLISTED:
            source = ROOT / rel
            self.assertTrue(source.is_file(), f"{rel} moved; update ALLOWLISTED")
            (self.tree / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, self.tree / rel)
        self.rng = random.Random(20261020)

    def append(self, rel, text):
        with open(self.tree / rel, "a", encoding="utf-8") as f:
            f.write(text)

    def test_the_reviewed_false_positives_scan_clean(self):
        self.assertEqual(scan(self.tree), set())

    def test_real_credentials_in_allowlisted_files_are_still_found(self):
        alnum = string.ascii_letters + string.digits
        github = "gh" + "p_" + fake(self.rng, alnum, 36)
        aws = "AK" + "IA" + fake(self.rng, string.ascii_uppercase + "234567", 16)
        generic = fake(self.rng, alnum, 40)
        pem = (
            "-----BEGIN " + "PRIVATE KEY-----\n"
            + "\n".join(fake(self.rng, alnum + "+/", 64) for _ in range(6))
            + "\n-----END " + "PRIVATE KEY-----\n"
        )
        planted = {
            # A non-digest value in a manifest, beside the allowed digests.
            ("generic-api-key", ALLOWLISTED[0]): f'\n{{"api_key": "{generic}"}}\n',
            ("github-pat", ALLOWLISTED[1]): f'\n{{"authorization": "{github}"}}\n',
            # The private-key allowlist on idp.rs must not hide other rules.
            ("aws-access-token", ALLOWLISTED[2]): f'\nconst LEAKED: &str = "{aws}";\n',
            ("private-key", ALLOWLISTED[3]): f'\nconst REAL: &str = "{pem}";\n',
            # Same file as the allowed test token, on a line the allowlist does not name.
            ("generic-api-key", ALLOWLISTED[4]): f'\nlet api_token = "{generic}";\n',
            ("generic-api-key", ALLOWLISTED[5]): f'\nlet secret_key = "{generic}";\n',
        }
        for (_, rel), text in planted.items():
            self.append(rel, text)
        (self.tree / "crates/hearth-control/src").mkdir(parents=True, exist_ok=True)
        (self.tree / "crates/hearth-control/src/leak.rs").write_text(
            f'const KEY: &str = "{pem}";\n', encoding="utf-8"
        )
        planted[("private-key", "crates/hearth-control/src/leak.rs")] = ""

        found = scan(self.tree)
        for rule, rel in planted:
            self.assertIn((rule, rel), found, f"{rule} planted in {rel} was not found")


if __name__ == "__main__":
    unittest.main()
