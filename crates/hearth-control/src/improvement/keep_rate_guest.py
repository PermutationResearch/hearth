#!/usr/bin/env python3
"""Count attributable Git lines surviving on a recorded default ref.

Run only through the admitted home-machine executor. JSON stdin is supplied by
Hearth, not by a guest or HTTP caller: repository, base, proposal, candidate,
target_ref, published_at and observed_at. Times are control-plane Unix seconds.
The caller authenticates the fleet publication and ensures this is the first
trusted observation at/after seven days. A guest-owned Git object store alone
cannot prove who authored a commit or when a ref was observed.

Only counts and immutable OIDs leave the guest. Text is processed locally. The
calculation is a descriptive proxy, not a claim of quality or benefit.
"""

import json
import os
import re
import selectors
import shutil
import subprocess
import sys
import tempfile
import time

SEVEN_DAYS = 7 * 24 * 60 * 60
MAX_INPUT = 16384
MAX_GIT_OUTPUT = 16 * 1024 * 1024
GIT_TIMEOUT = 30
GIT_EXECUTABLE = "git"
METHOD = "git-blame-rename-v1"
# A conservative built-in exclusion policy, applied at both rename endpoints.
# Projects with other generated paths must configure and verify that policy at
# the trusted host boundary before enabling measurement.
EXCLUDED_DIRS = frozenset({".git", "node_modules", "vendor", "target", "dist", "build", "generated", "__generated__"})
EXCLUDED_FILES = frozenset({"Cargo.lock", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "composer.lock", "Gemfile.lock", "go.sum"})


class Unavailable(Exception):
    pass


def git(args, *, repo=None, gitdir=None, allow_one=False):
    """Run read-only Git with bounded output, isolated configuration and time."""
    env = {
        "PATH": "/run/current-system/sw/bin:/usr/bin:/bin",
        "HOME": "/nonexistent", "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_ATTR_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0", "GIT_OPTIONAL_LOCKS": "0",
        "GIT_NO_REPLACE_OBJECTS": "1", "GIT_PAGER": "cat",
    }
    command = [GIT_EXECUTABLE, "--no-replace-objects", "--literal-pathspecs"]
    if repo is not None:
        command += ["-C", repo]
    if gitdir is not None:
        command += ["--git-dir", gitdir]
    command += ["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null",
                "-c", "core.attributesFile=/dev/null", "-c", "core.quotePath=false"] + args
    try:
        # Keep Git in the executor's process group so transport cancellation
        # terminates it together with this helper.
        proc = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, env=env)
    except OSError as exc:
        raise Unavailable("git_unavailable") from exc
    chunks, size, deadline = [], 0, time.monotonic() + GIT_TIMEOUT
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while selector.get_map():
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise Unavailable("git_timeout")
                for key, _ in selector.select(remaining):
                    block = os.read(key.fileobj.fileno(), 65536)
                    if not block:
                        selector.unregister(key.fileobj)
                        continue
                    size += len(block)
                    if size > MAX_GIT_OUTPUT:
                        raise Unavailable("git_output_limit")
                    chunks.append(block)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise Unavailable("git_timeout")
        code = proc.wait(timeout=remaining)
    except (Unavailable, subprocess.TimeoutExpired) as exc:
        try:
            proc.kill()
        except ProcessLookupError:
            pass
        proc.wait()
        if isinstance(exc, Unavailable):
            raise
        raise Unavailable("git_timeout") from exc
    finally:
        proc.stdout.close()
    if code != 0 and not (allow_one and code == 1):
        raise Unavailable("git_command_failed")
    return code, b"".join(chunks)


def text(data):
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise Unavailable("unsupported_path_or_text") from exc


def oid(value):
    if not isinstance(value, str) or not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", value):
        raise Unavailable("invalid_commit_id")
    return value


def excluded(path):
    parts = path.split("/")
    return (any(part in EXCLUDED_DIRS for part in parts) or parts[-1] in EXCLUDED_FILES
            or parts[-1].endswith((".min.js", ".min.css", ".generated", ".generated.ts", ".generated.rs")))


def clean_path(raw):
    path = text(raw)
    # Git blame quotes paths containing control characters. Refuse rather than
    # confuse a quoted filename with a different source path.
    if not path or path.startswith('"') or any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise Unavailable("unsupported_path")
    return path


def changes(view, older, newer):
    _, data = git(["diff-tree", "--no-commit-id", "--name-status", "-r", "-z", "-M1%",
                   "--no-ext-diff", "--no-textconv", older, newer, "--"], gitdir=view)
    fields = data.split(b"\0")
    result, index = [], 0
    while index < len(fields) and fields[index]:
        status = fields[index][:1]
        index += 1
        if index >= len(fields) or not fields[index]:
            raise Unavailable("malformed_git_output")
        first = clean_path(fields[index])
        index += 1
        if status == b"R":
            if index >= len(fields) or not fields[index]:
                raise Unavailable("malformed_git_output")
            result.append(("R", first, clean_path(fields[index])))
            index += 1
        elif status in (b"A", b"M", b"D", b"T"):
            result.append((status.decode(), first, None))
        else:
            raise Unavailable("unsupported_diff_status")
    return result


def regular_text(view, rev, path):
    _, tree = git(["ls-tree", "-z", rev, "--", path], gitdir=view)
    if not tree:
        return False
    if not (tree.startswith(b"100644 blob ") or tree.startswith(b"100755 blob ")):
        return False
    _, data = git(["cat-file", "blob", rev + ":" + path], gitdir=view)
    if b"\0" in data:
        return False
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return True


def blame(view, rev, path, proposal):
    _, data = git(["blame", "--line-porcelain", rev, "--", path], gitdir=view)
    header, filename, result = None, None, set()
    for line in text(data).splitlines():
        if line.startswith("filename "):
            filename = clean_path(line[9:].encode("utf-8"))
        elif line.startswith("\t"):
            if header is None or filename is None:
                raise Unavailable("malformed_blame")
            if header[0] == proposal:
                result.add((filename, header[1]))
            header, filename = None, None
        else:
            fields = line.split(" ", 2)
            if len(fields) >= 2 and re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", fields[0]):
                try:
                    header = (fields[0], int(fields[1]))
                except ValueError as exc:
                    raise Unavailable("malformed_blame") from exc
                filename = None
    return result


def calculate(request):
    if not isinstance(request, dict):
        raise Unavailable("invalid_input")
    repo = request.get("repository")
    ref = request.get("target_ref")
    if not isinstance(repo, str) or not os.path.isabs(repo) or "\0" in repo:
        raise Unavailable("invalid_repository")
    if not isinstance(ref, str) or not ref.startswith("refs/heads/") or len(ref) > 1024:
        raise Unavailable("invalid_target_ref")
    base, proposal, candidate = (oid(request.get(key)) for key in ("base", "proposal", "candidate"))
    published, observed = request.get("published_at"), request.get("observed_at")
    if type(published) is not int or type(observed) is not int or published < 0 or observed - published < SEVEN_DAYS:
        raise Unavailable("observation_too_early")
    git(["check-ref-format", ref], repo=repo)
    _, shallow = git(["rev-parse", "--is-shallow-repository"], repo=repo)
    if shallow.strip() != b"false":
        raise Unavailable("shallow_repository")
    _, common = git(["rev-parse", "--path-format=absolute", "--git-common-dir"], repo=repo)
    common_path = text(common).strip()
    _, object_format = git(["rev-parse", "--show-object-format"], repo=repo)
    fmt = text(object_format).strip()
    if fmt not in ("sha1", "sha256"):
        raise Unavailable("unsupported_object_format")
    _, observed_oid = git(["rev-parse", "--verify", "--end-of-options", ref + "^{commit}"], repo=repo)
    head = oid(text(observed_oid).strip())
    with tempfile.TemporaryDirectory(prefix="hearth-keep-rate-") as view:
        git(["init", "--bare", "--quiet", "--template=", "--object-format=" + fmt, view])
        shutil.rmtree(os.path.join(view, "objects"))
        os.symlink(os.path.join(common_path, "objects"), os.path.join(view, "objects"))
        for commit in (base, proposal, candidate, head):
            _, resolved = git(["rev-parse", "--verify", "--end-of-options", commit + "^{commit}"], gitdir=view)
            if text(resolved).strip() != commit:
                raise Unavailable("commit_id_mismatch")
        _, parents = git(["rev-list", "--parents", "-n", "1", proposal], gitdir=view)
        if text(parents).split() != [proposal, base]:
            raise Unavailable("ambiguous_agent_commit")
        _, parents = git(["rev-list", "--parents", "-n", "1", candidate], gitdir=view)
        parts = text(parents).split()
        if len(parts) != 3 or parts[0] != candidate or parts[2] != proposal:
            raise Unavailable("unverified_integration_commit")
        code, _ = git(["merge-base", "--is-ancestor", candidate, head], gitdir=view, allow_one=True)
        if code:
            raise Unavailable("candidate_not_reachable")
        authored = changes(view, base, proposal)
        later = changes(view, proposal, head)
        destinations = {}
        for kind, old, new in later:
            if kind == "R":
                destinations[old] = new
            elif kind in ("D", "T"):
                destinations[old] = None
        eligible, paths = set(), set()
        for kind, old, new in authored:
            if kind in ("D", "T"):
                continue
            path = new if kind == "R" else old
            if excluded(path) or (kind == "R" and excluded(old)) or not regular_text(view, proposal, path):
                continue
            eligible.update(blame(view, proposal, path, proposal))
            destination = destinations.get(path, path)
            if destination is not None:
                paths.add(destination)
        if not eligible:
            raise Unavailable("no_eligible_lines")
        kept = set()
        for path in paths:
            if excluded(path) or not regular_text(view, head, path):
                continue
            kept.update(blame(view, head, path, proposal) & eligible)
        return {"status": "available", "origin_commit": proposal, "observed_head": head,
                "kept": len(kept), "eligible_lines": len(eligible), "method": METHOD}


def main():
    try:
        raw = sys.stdin.buffer.read(MAX_INPUT + 1)
        if len(raw) > MAX_INPUT:
            raise Unavailable("input_too_large")
        try:
            request = json.loads(raw)
        except (ValueError, UnicodeDecodeError) as exc:
            raise Unavailable("invalid_input") from exc
        result = calculate(request)
    except Unavailable as exc:
        result = {"status": "unavailable", "reason": str(exc)}
    except (OSError, ValueError, subprocess.SubprocessError):
        result = {"status": "unavailable", "reason": "measurement_failed"}
    print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main()
