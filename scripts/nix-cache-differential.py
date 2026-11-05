#!/usr/bin/env python3
"""Damages hearth-nix-cache's fixture and compares the crate with stock Nix on each result.

For every case it asks three things:

  crate   does hearth-nix-cache accept the staged directory?
  raw     does stock Nix accept that directory as it stands?
  served  does stock Nix accept what the crate would serve from it?

The rule that must hold: whatever the crate accepts, stock Nix accepts as served. Raw and
crate answers are pinned too, so a Nix upgrade that changes one is seen. Where raw refuses
and the crate accepts, the damage is in a field the crate never serves.

It writes only to a temporary directory: `file://` and a local store root are all it uses.

    HEARTH_BUILD_CACHE_CARGO=cargo python3 scripts/nix-cache-differential.py

The crate runs where this script does, so HEARTH_BUILD_CACHE_CARGO must name a local cargo.
"""

import os
import pathlib
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
FIXTURE = ROOT / "crates/hearth-nix-cache/tests/fixtures/real-nix-2.35.2"
OUT_NAME = "p9davpd4xl88fabsh90hgaf941m5l906-hearth-fixture-multi"
OUT = f"/nix/store/{OUT_NAME}"
MULTI = "p9davpd4xl88fabsh90hgaf941m5l906"
TOP = "8qjk5pmi6bvyggx713rskvcdnbmcn37b"
DEP = "x5il8rfkil9s4xxw828aikg1kn6lzqhs"
SRC = "y7knyhkfzqj25rybw9zbhi1hdap49i3h"
DEP_NAR = "13w19wwvpfqyfq1fixzqjphj7dil4vlv9gada02f9kpl04qnmkw4"


def narinfo(cache, path_hash):
    return cache / f"{path_hash}.narinfo"


def nar(cache):
    return cache / "nar" / f"{DEP_NAR}.nar"


def set_field(cache, path_hash, key, value):
    path = narinfo(cache, path_hash)
    path.write_text(re.sub(rf"^{key}: .*$", f"{key}: {value}", path.read_text(), flags=re.M))


def append(cache, path_hash, line):
    path = narinfo(cache, path_hash)
    path.write_text(path.read_text() + line + "\n")


def unsign(cache, path_hash):
    path = narinfo(cache, path_hash)
    kept = [line for line in path.read_text().splitlines() if not line.startswith("Sig: ")]
    path.write_text("\n".join(kept) + "\n")


def untouched(_cache):
    pass


def unsigned(cache):
    unsign(cache, DEP)


def unsigned_content_addressed(cache):
    unsign(cache, SRC)


def forged(cache):
    set_field(cache, DEP, "Sig", "hearth-fixture-1:" + "A" * 86 + "==")


def other_paths_signature(cache):
    lines = narinfo(cache, TOP).read_text().splitlines()
    set_field(cache, DEP, "Sig", next(line[5:] for line in lines if line.startswith("Sig: ")))


def reference_removed(cache):
    set_field(cache, TOP, "References", "")


def truncated(cache):
    nar(cache).write_bytes(nar(cache).read_bytes()[:-1])


def appended(cache):
    nar(cache).write_bytes(nar(cache).read_bytes() + b"x")


def other_bytes(cache):
    data = bytearray(nar(cache).read_bytes())
    data[-1] ^= 1
    nar(cache).write_bytes(bytes(data))


def nar_missing(cache):
    nar(cache).unlink()


def closure_hole(cache):
    narinfo(cache, DEP).unlink()
    nar(cache).unlink()


def other_url(cache):
    set_field(cache, TOP, "URL", f"nar/{DEP_NAR}.nar")


def extra_file(cache):
    (cache / "notes.txt").write_text("hello")


def repeated_hash(cache):
    append(cache, DEP, f"NarHash: sha256:{'0' * 52}")


def priority(value):
    def damage(cache):
        with open(cache / "nix-cache-info", "a", encoding="utf-8") as info:
            info.write(f"Priority: {value}\n")

    return damage


def content_address(path_hash, value):
    def damage(cache):
        append(cache, path_hash, f"CA: {value}")

    return damage


def false_deriver(cache):
    set_field(cache, TOP, "Deriver", f"{'0' * 32}-false.drv")


def foreign_signature(cache):
    append(cache, DEP, f"Sig: someone@else:{'A' * 86}==")


# Name, damage, does the crate accept, does stock Nix accept the raw directory.
CASES = [
    ("untouched", untouched, True, True),
    ("unsigned path", unsigned, False, False),
    ("unsigned content-addressed path", unsigned_content_addressed, False, True),
    ("forged signature, trusted name", forged, False, False),
    ("signature from another path", other_paths_signature, False, False),
    ("reference removed", reference_removed, False, False),
    ("NAR truncated", truncated, False, False),
    ("NAR bytes appended", appended, False, True),
    ("NAR same size, other bytes", other_bytes, False, False),
    ("NAR missing", nar_missing, False, False),
    ("reference missing from the cache", closure_hole, False, False),
    ("URL names another file", other_url, False, False),
    ("extra file in the cache", extra_file, False, True),
    ("NarHash repeated with another value", repeated_hash, False, False),
    ("Priority empty", priority(""), True, False),
    ("Priority out of range", priority("99999999999"), True, False),
    ("CA junk", content_address(TOP, "hello"), True, False),
    ("CA with a false hash", content_address(TOP, f"fixed:r:sha256:{'0' * 52}"), True, False),
    ("CA text on a self-reference", content_address(MULTI, f"text:sha256:{'0' * 52}"), True, False),
    ("Deriver false", false_deriver, True, True),
    ("foreign signature with an odd name", foreign_signature, True, True),
]


def nix_accepts(cache, store, key):
    env = dict(os.environ, NIX_CONFIG="experimental-features = nix-command")
    done = subprocess.run(
        ["nix", "copy", "--from", f"file://{cache}", "--to", str(store),
         "--option", "trusted-public-keys", key,
         "--option", "require-sigs", "true",
         "--option", "substituters", "",
         OUT],
        capture_output=True, text=True, env=env, timeout=120, check=False,
    )
    return done.returncode == 0, done.stderr


def crate_view(cargo, cache, out, key):
    done = subprocess.run(
        [*cargo, "run", "--quiet", "--locked", "--offline", "-j", "2",
         "-p", "hearth-nix-cache", "--example", "publication_view",
         "--", str(cache), str(out), key, OUT_NAME],
        capture_output=True, text=True, cwd=ROOT, timeout=300, check=False,
    )
    if done.returncode not in (0, 1):
        sys.exit(f"the crate's example did not run:\n{done.stderr}")
    return done.returncode == 0


def main():
    if shutil.which("nix") is None:
        print("SKIP  nix is not installed")
        return 0
    cargo = os.environ.get("HEARTH_BUILD_CACHE_CARGO")
    if not cargo or "lima-dev" in cargo:
        print("SKIP  HEARTH_BUILD_CACHE_CARGO must name a local cargo for this step")
        return 0
    cargo = shlex.split(cargo)
    key = (FIXTURE / "trusted.pub").read_text().strip()
    word = {True: "accepted", False: "refused"}
    failed = 0
    print(f"{'':6}{'case':38}{'crate':10}{'raw Nix':10}served to Nix")
    for name, damage, expect_crate, expect_raw in CASES:
        with tempfile.TemporaryDirectory() as work:
            # Resolved: Nix refuses a store root reached through a symlink, and a temporary
            # directory on macOS is under one.
            work = pathlib.Path(work).resolve()
            cache = work / "cache"
            shutil.copytree(FIXTURE / "plain", cache)
            for empty in ("log", "build-trace-v2"):
                (cache / empty).mkdir()
            damage(cache)
            crate = crate_view(cargo, cache, work / "view", key)
            raw, raw_error = nix_accepts(cache, work / "raw-store", key)
            served, served_error = (
                nix_accepts(work / "view", work / "view-store", key) if crate else (None, "")
            )
        problems = []
        if crate != expect_crate:
            problems.append("crate moved")
        if raw != expect_raw:
            problems.append("raw Nix moved")
        if crate and not served:
            problems.append("THE CRATE ACCEPTED WHAT NIX REFUSES AS SERVED")
        failed += 1 if problems else 0
        served_word = word[served] if crate else "-"
        status = "ok" if not problems else "FAIL"
        print(f"{status:6}{name:38}{word[crate]:10}{word[raw]:10}{served_word} {'; '.join(problems)}")
        if problems:
            for error in (raw_error, served_error):
                lines = [line for line in error.splitlines() if "error" in line.lower()]
                print(f"      nix said: {lines[0][:150] if lines else '(no error line)'}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
