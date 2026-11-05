#!/usr/bin/env python3
"""Run only inside a marked disposable Linux guest with emulated KVM."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import traceback

try:
    if os.geteuid() != 0 or not Path('/run/hearth-disposable-firecracker-probe').is_file():
        raise RuntimeError('requires marked disposable root guest')
    fd = os.open('/dev/kvm', os.O_RDWR | os.O_CLOEXEC)
    try:
        version = fcntl.ioctl(fd, 0xAE00, 0)
    finally:
        os.close(fd)
    print(f'HEARTH_KVM_PROBE_API={version}', flush=True)
    if version != 12:
        raise RuntimeError('unsupported KVM API')
    config = {
        'boot-source': {'kernel_image_path':'/var/tmp/hearth-fc/vmlinux',
                        'initrd_path':'/var/tmp/hearth-fc/initramfs.gz',
                        'boot_args':'console=ttyS0 reboot=k panic=1'},
        'machine-config': {'vcpu_count':1, 'mem_size_mib':128},
        'drives': [], 'network-interfaces': [],
    }
    Path('/var/tmp/hearth-fc/config.json').write_text(json.dumps(config))
    result = subprocess.run(['/var/tmp/hearth-fc/firecracker', '--no-api', '--config-file',
                             '/var/tmp/hearth-fc/config.json'], text=True, capture_output=True,
                            timeout=240)
    print('HEARTH_FIRECRACKER_EXIT=' + str(result.returncode), flush=True)
    print(result.stdout, flush=True)
    print(result.stderr, flush=True)
    if result.returncode != 0 or 'HEARTH_FC_RUNNER_PASS' not in result.stdout or 'HEARTH_FC_SANDBOX_PASS' not in result.stdout:
        raise RuntimeError('microVM did not complete the sandbox checks')
    print('HEARTH_FIRECRACKER_SANDBOX_PASS', flush=True)
except BaseException:
    print('HEARTH_FIRECRACKER_PROBE_FAIL', flush=True)
    traceback.print_exc()
    sys.exit(1)
