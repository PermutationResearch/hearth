from pathlib import Path
import hashlib,json,os,stat,subprocess,sys,time

expected=json.loads(sys.argv[1])
root=Path('/var/lib/hearth-abx01a16')
target=root/'docker-data'
assert subprocess.run(['findmnt','-n',str(target)],capture_output=True).returncode!=0
subprocess.run(['modprobe','nbd','nbds_max=1','max_part=0'],check=True)
device=Path('/dev/nbd0')
assert stat.S_ISBLK(device.stat().st_mode)
assert subprocess.run(['findmnt','-n','-S',str(device)],capture_output=True).returncode!=0
pidfile=root/'run/ssd-nbd-client.pid'
if Path('/sys/block/nbd0/pid').exists():
    assert pidfile.exists()
    args=Path('/proc')/pidfile.read_text().strip()/'cmdline'
    argv=args.read_bytes().split(b'\0')
    assert b'--connect=/dev/nbd0' in argv and b'nbd://127.0.0.1:55449/hearth01a16' in argv
else:
    assert not pidfile.exists()
    subprocess.run(['/usr/bin/qemu-nbd','--fork','--pid-file='+str(pidfile),'--connect='+str(device),'--format=raw','nbd://127.0.0.1:55449/hearth01a16'],check=True)
size=int(subprocess.check_output(['blockdev','--getsize64',str(device)],text=True))
assert size==expected['size']
with device.open('rb',buffering=0) as f:
    for offset,digest in expected['chunks'].items():
        f.seek(int(offset));assert hashlib.sha256(f.read(1024*1024)).hexdigest()==digest
old_uuid=subprocess.check_output(['blkid','-p','-s','UUID','-o','value',str(root/'docker-data.ext4')],text=True).strip()
new_uuid=subprocess.check_output(['blkid','-s','UUID','-o','value',str(device)],text=True).strip()
assert old_uuid and new_uuid==old_uuid
print('NBD size, sampled hashes, and original ext4 identity verified',flush=True)
check=subprocess.run(['e2fsck','-f','-n',str(device)],capture_output=True,text=True)
print(check.stdout,flush=True)
assert check.returncode==0,check.stderr
subprocess.run(['mount','-t','ext4','-o','nosuid,nodev',str(device),str(target)],check=True)
mount=json.loads(subprocess.check_output(['findmnt','-J',str(target)],text=True))['filesystems'][0]
assert mount['source']==str(device) and mount['target']==str(target)
probe=target/'.hearth-storage-probe-01a16'
assert not probe.exists()
t=time.monotonic()
with probe.open('xb') as f:f.write(b'hearth-ssd-block-probe\n');f.flush();os.fsync(f.fileno())
elapsed=time.monotonic()-t
probe.unlink()
fd=os.open(target,os.O_RDONLY|os.O_DIRECTORY)
try:os.fsync(fd)
finally:os.close(fd)
result=dict(cold_copy_sha256=expected['sha256'],size=size,ext4_uuid=new_uuid,chunks=expected['chunks'],mount=mount,probe_fsync_seconds=elapsed,nbd_client_pid=int(pidfile.read_text()),original_unchanged=True)
p=root/'run/storage-ssd-01a16.json';p.write_text(json.dumps(result,indent=2)+'\n');p.chmod(0o600)
print(json.dumps(result),flush=True)
