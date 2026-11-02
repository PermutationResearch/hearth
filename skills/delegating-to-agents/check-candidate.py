#!/usr/bin/env python3
"""Verify that candidate.json matches SKILL.md under Hearth's draft normalization.

The one extraction convention:

  * `name` and `description` come from the front matter (`---` … `---`).
  * The body is every byte after the closing `---` line, with only trailing
    whitespace removed (`body.trim_end()`). Leading whitespace is NOT
    removed: a blank line after `---` is part of the body, so do not add one.

This matches `hearth-control`'s `skills::check_draft`, which trims the
description and the end of the body and leaves the body's leading bytes as
written. The eval candidate digest folds in these exact three strings, so a
byte-level mismatch here means publication cannot find the evaluated run.

Exits 0 on a match, 1 otherwise, printing the first difference.
"""

import json
import sys
from pathlib import Path

here = Path(__file__).resolve().parent
skill = here / "SKILL.md"
candidate = here / "candidate.json"

text = skill.read_text()
if not text.startswith("---\n"):
    sys.exit(f"{skill}: missing opening front matter")

# Front matter is between the first two `---` lines.
body = text[4:]  # after the opening "---\n"
close = body.index("\n---")  # the closing "---" line
fm = body[:close]
# The body starts after the closing "---" line and its newline.
rest = body[close + 4:]
if rest.startswith("\n"):
    rest = rest[1:]
body = rest.rstrip("\n").rstrip()  # body.trim_end()

meta = {}
for line in fm.splitlines():
    if ":" in line:
        key, value = line.split(":", 1)
        meta[key.strip()] = value.strip()

name = meta["name"]
description = meta["description"].strip()  # description.trim()

expected = {"skill": {"name": name, "description": description, "body": body}}
actual = json.loads(candidate.read_text())

errors = []
for field in ("name", "description", "body"):
    if expected["skill"][field] != actual["skill"][field]:
        errors.append(f"{field}: SKILL.md {expected['skill'][field]!r} != candidate {actual['skill'][field]!r}")
if set(actual.keys()) != {"skill"} or set(actual["skill"].keys()) != {"name", "description", "body"}:
    errors.append(f"candidate shape is {list(actual['skill'].keys())}, expected name/description/body")

# Hearth caps (skills.rs): name rule, description 1..=200, body 1..=20000, no NUL.
if not name or not name.replace("-", "").isalnum() or any(c.isupper() for c in name):
    errors.append(f"name {name!r} is not lower-case letters/digits joined by single hyphens")
if not (1 <= len(description) <= 200):
    errors.append(f"description length {len(description)} outside 1..=200")
if not (1 <= len(body) <= 20000):
    errors.append(f"body length {len(body)} outside 1..=20000")
if "\x00" in body:
    errors.append("body contains a NUL")

if errors:
    for e in errors:
        print(f"FAIL: {e}", file=sys.stderr)
    sys.exit(1)
print(f"OK: candidate.json matches SKILL.md (description {len(description)} chars, body {len(body)} chars)")
