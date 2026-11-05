#!/usr/bin/env python3
"""Build a disposable SSH-enabled Firecracker initramfs inside its Linux host."""
import gzip
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

if os.geteuid() != 0 or not Path('/run/hearth-disposable-zfs-probe').is_file():
    raise SystemExit('requires marked disposable root guest')
seed = Path('/mnt/seed')
output = Path(sys.argv[1])
files = {}
directories = {'dev', 'bin', 'proc', 'sys', 'run', 'run/sshd', 'tmp', 'etc', 'etc/ssh',
               'home', 'home/alice', 'usr', 'usr/bin', 'usr/sbin', 'usr/lib',
               'usr/lib/openssh', 'usr/local', 'usr/local/libexec', 'lib'}


def add(name, data, mode=0o755, uid=0, gid=0, kind=stat.S_IFREG, major=0, minor=0):
    name = name.lstrip('/')
    parent = Path(name).parent
    while str(parent) != '.':
        directories.add(str(parent))
        parent = parent.parent
    files[name] = (kind | mode, data, uid, gid, major, minor)


def binary(path, destination=None):
    source = Path(path)
    if not source.is_file():
        raise RuntimeError(f'missing guest binary: {path}')
    add(destination or path, source.read_bytes())
    result = subprocess.run(['ldd', path], text=True, capture_output=True)
    if result.returncode and 'not a dynamic executable' in result.stdout + result.stderr:
        return
    if result.returncode:
        raise RuntimeError(f'cannot inspect dependencies for {path}: {result.stderr}')
    if 'not found' in result.stdout:
        raise RuntimeError(f'missing dependency for {path}: {result.stdout}')
    for lib in re.findall(r'(?<!\S)(/[^\s()]+)', result.stdout):
        library = Path(lib)
        if library.is_file():
            add(lib, library.read_bytes(), 0o755)


for executable in ['/usr/sbin/sshd', '/bin/bash', '/usr/bin/env', '/usr/bin/setpriv', '/usr/bin/setsid']:
    binary(executable)
optional_session = Path('/usr/lib/openssh/sshd-session')
if optional_session.is_file():
    binary(str(optional_session))
optional_auth = Path('/usr/lib/openssh/sshd-auth')
if optional_auth.is_file():
    binary(str(optional_auth))
add('/bin/busybox', (seed/'busybox').read_bytes())
binary(str(seed/'hearth-script'), '/usr/local/libexec/hearth-script')
add('/init', (seed/'ssh-init.sh').read_bytes())
add('/principal-handler', (seed/'principal-handler.sh').read_bytes())
add('/dev/console', b'', 0o600, kind=stat.S_IFCHR, major=5, minor=1)
add('/dev/null', b'', 0o666, kind=stat.S_IFCHR, major=1, minor=3)
add('/dev/zero', b'', 0o666, kind=stat.S_IFCHR, major=1, minor=5)
add('/dev/random', b'', 0o666, kind=stat.S_IFCHR, major=1, minor=8)
add('/dev/urandom', b'', 0o666, kind=stat.S_IFCHR, major=1, minor=9)
add('/dev/tty', b'', 0o666, kind=stat.S_IFCHR, major=5, minor=0)
add('/bin/sh', b'bash', 0o777, kind=stat.S_IFLNK)
add('/etc/passwd', b'root:x:0:0:root:/root:/bin/bash\nsshd:x:111:65534:sshd:/run/sshd:/bin/false\nalice:x:1000:1000:Alice:/home/alice:/bin/bash\n', 0o644)
add('/etc/group', b'root:x:0:\nsshd:x:111:\nalice:x:1000:\nnogroup:x:65534:\n', 0o644)
add('/etc/shadow', b'root:!:20000:0:99999:7:::\nsshd:!:20000:0:99999:7:::\nalice:$6$test$not-a-password:20000:0:99999:7:::\n', 0o600)
add('/etc/nsswitch.conf', b'passwd: files\ngroup: files\nshadow: files\nhosts: files\n', 0o644)
add('/etc/hosts', b'127.0.0.1 localhost\n', 0o644)
add('/etc/ssh/user_ca.pub', (seed/'guest-ca.pub').read_bytes(), 0o644)
add('/etc/ssh/ssh_host_ed25519_key', (seed/'guest-host').read_bytes(), 0o600)
add('/etc/ssh/ssh_host_ed25519_key.pub', (seed/'guest-host.pub').read_bytes(), 0o644)
add('/etc/ssh/principals', b'no-principal-yet\n', 0o644)
add('/etc/ssh/sshd_config', b'''Port 2222
ListenAddress 0.0.0.0
HostKey /etc/ssh/ssh_host_ed25519_key
TrustedUserCAKeys /etc/ssh/user_ca.pub
AuthorizedPrincipalsFile /etc/ssh/principals
AuthorizedKeysFile none
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitRootLogin no
StrictModes no
UseDNS no
AllowUsers alice
PidFile /run/sshd.pid
LogLevel VERBOSE
''', 0o600)
entries=[]
for directory in sorted(directories, key=lambda item: (item.count('/'),item)):
    mode=0o1777 if directory=='tmp' else 0o755
    uid=1000 if directory=='home/alice' else 0
    gid=1000 if directory=='home/alice' else 0
    entries.append((directory,stat.S_IFDIR|mode,b'',uid,gid,0,0))
for name,(mode,data,uid,gid,major,minor) in sorted(files.items()):
    entries.append((name,mode,data,uid,gid,major,minor))
entries.append(('TRAILER!!!',0,b'',0,0,0,0))
archive=bytearray()
for ino,(name,mode,data,uid,gid,major,minor) in enumerate(entries,1):
    encoded=name.encode()+b'\0'
    fields=[ino,mode,uid,gid,1,0,len(data),0,0,major,minor,len(encoded),0]
    archive.extend(b'070701'+b''.join(f'{value:08x}'.encode() for value in fields))
    archive.extend(encoded);archive.extend(b'\0'*((-len(archive))%4))
    archive.extend(data);archive.extend(b'\0'*((-len(archive))%4))
with gzip.open(output,'wb',compresslevel=6) as stream:
    stream.write(archive)
print(f'HEARTH_SSH_INITRAMFS_READY entries={len(entries)-1}', flush=True)
