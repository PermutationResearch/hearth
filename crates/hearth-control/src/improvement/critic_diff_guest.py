#!/usr/bin/env python3
"""Render a parked Fleet proposal's unified diff for the critic, read-only.

Run only through the admitted home-machine executor. Hearth supplies the JSON
on stdin, not a guest or an HTTP caller: repository, base, proposal,
bundle_path and bundle_sha256. They come from the attempt's stored receipt.

The bundle is verified against the receipt's digest, then unbundled into a
temporary repository that only borrows the checkout's objects (alternates).
Nothing is written to the checkout. Only the diff text and the two commit ids
leave the guest.
"""

import hashlib
import json
import os
import re
import selectors
import subprocess
import sys
import tempfile
import time

MAX_INPUT = 16384
MAX_GIT_OUTPUT = 16 * 1024 * 1024
MAX_BUNDLE_BYTES = 512 * 1024 * 1024
# The critic's bundle holds at most 256 KiB in all; leave room for evidence.
MAX_DIFF_BYTES = 192 * 1024
GIT_TIMEOUT = 30
GIT_EXECUTABLE = "git"


class Unavailable(Exception):
    pass


def git(args, *, repo=None, gitdir=None, allow_one=False):
    """Run Git with bounded output, isolated configuration and time."""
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
        raise Unavailable("unsupported_text") from exc


def oid(value):
    if not isinstance(value, str) or not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", value):
        raise Unavailable("invalid_commit_id")
    return value


def absolute(value, reason):
    if not isinstance(value, str) or not os.path.isabs(value) or "\0" in value or len(value) > 4096:
        raise Unavailable(reason)
    return value


def bundle_digest(path):
    """The bundle file's sha256, read once with a size bound."""
    digest, size = hashlib.sha256(), 0
    try:
        with open(path, "rb") as bundle:
            while True:
                block = bundle.read(1 << 20)
                if not block:
                    break
                size += len(block)
                if size > MAX_BUNDLE_BYTES:
                    raise Unavailable("bundle_too_large")
                digest.update(block)
    except OSError as exc:
        raise Unavailable("bundle_unreadable") from exc
    return digest.hexdigest()


def render(request):
    repo = absolute(request.get("repository"), "invalid_repository")
    bundle = absolute(request.get("bundle_path"), "invalid_bundle_path")
    base, proposal = oid(request.get("base")), oid(request.get("proposal"))
    expected = request.get("bundle_sha256")
    if not isinstance(expected, str) or not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise Unavailable("invalid_bundle_digest")
    if bundle_digest(bundle) != expected:
        raise Unavailable("bundle_digest_mismatch")
    _, common = git(["rev-parse", "--path-format=absolute", "--git-common-dir"], repo=repo)
    objects = os.path.join(text(common).strip(), "objects")
    _, object_format = git(["rev-parse", "--show-object-format"], repo=repo)
    fmt = text(object_format).strip()
    if fmt not in ("sha1", "sha256"):
        raise Unavailable("unsupported_object_format")
    with tempfile.TemporaryDirectory(prefix="hearth-critic-diff-") as view:
        git(["init", "--bare", "--quiet", "--template=", "--object-format=" + fmt, view])
        # Borrow the checkout's objects read-only; the bundle's own objects
        # land in this temporary repository, never in the checkout.
        info = os.path.join(view, "objects", "info")
        os.makedirs(info, exist_ok=True)
        with open(os.path.join(info, "alternates"), "w", encoding="utf-8") as alternates:
            alternates.write(objects + "\n")
        git(["bundle", "verify", "--quiet", bundle], gitdir=view)
        git(["bundle", "unbundle", bundle], gitdir=view)
        for commit in (base, proposal):
            try:
                _, resolved = git(["rev-parse", "--verify", "--end-of-options", commit + "^{commit}"],
                                  gitdir=view)
            except Unavailable as exc:
                if str(exc) == "git_command_failed":
                    raise Unavailable("commit_missing") from exc
                raise
            if text(resolved).strip() != commit:
                raise Unavailable("commit_id_mismatch")
        code, _ = git(["merge-base", "--is-ancestor", base, proposal], gitdir=view, allow_one=True)
        if code:
            raise Unavailable("base_not_ancestor")
        _, diff = git(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M",
                       base, proposal, "--"], gitdir=view)
    if not diff:
        raise Unavailable("empty_diff")
    if len(diff) > MAX_DIFF_BYTES:
        raise Unavailable("diff_too_large")
    return {"status": "available", "base": base, "proposal": proposal, "diff": text(diff)}


def main():
    try:
        raw = sys.stdin.buffer.read(MAX_INPUT + 1)
        if len(raw) > MAX_INPUT:
            raise Unavailable("input_too_large")
        try:
            request = json.loads(raw)
        except (ValueError, UnicodeDecodeError) as exc:
            raise Unavailable("invalid_input") from exc
        if not isinstance(request, dict):
            raise Unavailable("invalid_input")
        result = render(request)
    except Unavailable as exc:
        result = {"status": "unavailable", "reason": str(exc)}
    except (OSError, ValueError, subprocess.SubprocessError):
        result = {"status": "unavailable", "reason": "render_failed"}
    print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main()
