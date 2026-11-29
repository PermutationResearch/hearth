#!/usr/bin/env python3
"""Reject NUL bytes in the text files supplied by pre-commit."""
import pathlib
import sys

failed = False
for name in sys.argv[1:]:
    try:
        if b"\0" in pathlib.Path(name).read_bytes():
            print(f"{name}: contains a NUL byte", file=sys.stderr)
            failed = True
    except OSError as error:
        print(f"{name}: cannot read: {error}", file=sys.stderr)
        failed = True
sys.exit(1 if failed else 0)
