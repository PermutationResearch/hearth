"""Fixed read-only spec discovery. Invoked by Hearth with Python isolated mode."""
import json
import os
import stat
import sys

MAX_FILES = 64
MAX_FILE_BYTES = 32768
MAX_BYTES = 131072
MAX_ENTRIES = 20000
MAX_DEPTH = 32
MAX_PATH = 512
SKIP = {'.git', '.hg', '.svn', 'node_modules', 'vendor', 'target', 'build',
        'dist', '.venv', 'venv', '__pycache__', '.cache', '.next', '.turbo',
        'scratch', '.scratch', 'tmp', '.tmp', '.hearth'}


def scan(root):
    files = []
    total = 0
    visited = 0
    flags = os.O_RDONLY | os.O_NOFOLLOW

    def walk(fd, parts):
        nonlocal total, visited
        entries = []
        with os.scandir(fd) as stream:
            for entry in stream:
                visited += 1
                if visited > MAX_ENTRIES:
                    raise ValueError('scan exceeds 20000 directory entries')
                entries.append(entry.name)
        for name in sorted(entries):
            path = parts + [name]
            rel = '/'.join(path)
            info = os.stat(name, dir_fd=fd, follow_symlinks=False)
            if stat.S_ISDIR(info.st_mode):
                if name in SKIP:
                    continue
                if len(path) > MAX_DEPTH:
                    raise ValueError('scan exceeds 32 directory levels')
                child = os.open(name, flags | os.O_DIRECTORY, dir_fd=fd)
                try:
                    walk(child, path)
                finally:
                    os.close(child)
            elif stat.S_ISREG(info.st_mode) and (
                    name == 'SPEC.md' or (path[:2] == ['docs', 'specs'] and name.endswith('.md'))):
                if len(rel.encode('utf-8')) > MAX_PATH:
                    raise ValueError('spec path exceeds 512 bytes')
                if len(files) >= MAX_FILES:
                    raise ValueError('scan exceeds 64 spec files')
                source = os.open(name, flags | os.O_NONBLOCK, dir_fd=fd)
                with os.fdopen(source, 'rb') as handle:
                    if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                        raise ValueError('spec changed to a nonregular file')
                    data = handle.read(MAX_FILE_BYTES + 1)
                if len(data) > MAX_FILE_BYTES:
                    raise ValueError('spec file exceeds 32768 bytes: ' + rel)
                total += len(data)
                if total > MAX_BYTES:
                    raise ValueError('scan exceeds 131072 spec bytes')
                files.append({'path': rel, 'content': data.decode('utf-8')})

    fd = os.open(root, flags | os.O_DIRECTORY)
    try:
        walk(fd, [])
    finally:
        os.close(fd)
    return {'format': 'hearth.specs.scan.v1', 'files': files}


try:
    print(json.dumps(scan(sys.argv[1]), ensure_ascii=False, separators=(',', ':')))
except (OSError, ValueError, UnicodeError) as error:
    print('spec scan failed: ' + str(error), file=sys.stderr)
    sys.exit(1)
