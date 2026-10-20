from pathlib import Path
import hashlib, io, json, os, shutil, subprocess, tarfile, time

candidate=Path('/home/cno.guest/hearth-native-acceptance-20261019T041602Z')
bus_candidate=Path('/home/cno.guest/hearth-provider-20261018')
host=Path('/home/cno.guest/hearth-account-cutover-20261018-RwslHdXf/frozen/release/hearth-host')
pool='hearthnativeaccept20261019'
state=Path('/var/lib/hearth-native-guestproof-20261019')
backing=Path('/var/lib/hearth-native-guestproof-20261019.img')
name='provider-proof'
guest_stage='/var/lib/hearth-provider-qualification/bin'
evidence=candidate/'acceptance-logs'/('guest-supervision-'+time.strftime('%Y%m%dT%H%M%SZ',time.gmtime()))
evidence.mkdir(mode=0o700)
hh=[str(host),'--root',str(state),'--pool',pool,'--boot-timeout-secs','90','--stop-timeout-secs','15']
def run(args,**kwargs):
    result=subprocess.run(args,capture_output=True,timeout=kwargs.pop('timeout',120),**kwargs)
    if result.returncode:
        raise RuntimeError('command failed '+repr(args[:6])+': '+result.stderr.decode(errors='replace')[-2000:])
    return result.stdout
def rpc(request):
    reply=json.loads(run(hh+['rpc'],input=json.dumps(request).encode()))
    if not reply.get('ok'): raise RuntimeError('isolated Host RPC failed: '+str(reply.get('error')))
    return reply['result']
def ssh(command,**kwargs):
    return run(hh+['machine','ssh',name,'--',command],**kwargs)
assert os.geteuid()==0 and host.is_file()
assert hashlib.file_digest(host.open('rb'),'sha256').hexdigest()=='457916027848df8fcb9af89d1344a5b982758bebb87c6e7c1a3511a06ba28bd4'
assert (bus_candidate/'guest-supervision-20261018T201900Z/host-sha256.txt').read_text().strip()=='457916027848df8fcb9af89d1344a5b982758bebb87c6e7c1a3511a06ba28bd4'
assert not state.exists() and not backing.exists(),'preexisting proof paths; refuse replacement'
assert shutil.disk_usage('/').free>=3*1024**3,'insufficient measured capacity'
interfaces=json.loads(run(['ip','-j','link','show']))
assert not [i for i in interfaces if i['ifname'].startswith('hth')],'another guest TAP is active'
assert subprocess.run(['pgrep','-x','firecracker'],capture_output=True).returncode==1,'another VMM is active'
assert pool not in run(['zpool','list','-H','-o','name']).decode().splitlines(),'pool name already exists'
artifacts={'hearth-guest-launcher': {'path': '/home/cno.guest/hearth-target/release/hearth-guest-launcher', 'sha256': '883616a003ce96a074057ee44467132bc222a2cb2d9c3db9483bef38e897d0b3'}, 'hearth-guest-fixture': {'path': '/home/cno.guest/hearth-target/release/hearth-guest-fixture', 'sha256': '11938a536d28be7af64fef0ea8c193bc740a23642b302ff6305dad2cace99786'}, 'managed': {'path': '/home/cno.guest/hearth-target/release/deps/managed-b91d4d4e8f1814f6', 'sha256': 'ce2f85aae910be08fceedc0c40ef0242775ac2056b6b014459efd94a1314900c'}}
for entry in artifacts.values():
    assert hashlib.sha256(Path(entry['path']).read_bytes()).hexdigest()==entry['sha256']
(evidence/'artifacts.json').write_text(json.dumps(artifacts,indent=2))
(evidence/'host-sha256.txt').write_text(hashlib.sha256(host.read_bytes()).hexdigest()+'\n')
owned_pool=False
created=False
try:
    with backing.open('xb') as f: f.truncate(4*1024**3)
    backing.chmod(0o600)
    run(['zpool','create',pool,str(backing)])
    owned_pool=True
    run(['zfs','set','quota=800M',pool])
    run(hh+['image','import','ubuntu','--kernel','/home/cno.guest/fc/vmlinux','--rootfs-squashfs','/home/cno.guest/fc/rootfs.squashfs','--size-gib','2'])
    machine=rpc({'op':'create','name':name,'image':'ubuntu','vcpus':1,'mem_mib':512})
    created=True
    rpc({'op':'start','name':name,'accounts':[{'name':'hthprovider20261018','uid':25000,'sudo':False}]})
    ssh('usermod -L -s /usr/sbin/nologin hthprovider20261018 && rm -f /etc/ssh/hearth_principals/hthprovider20261018; test ! -e /home/hthprovider20261018/.ssh/authorized_keys; test ! -e /etc/sudoers.d/hearth; passwd -S hthprovider20261018')
    facts=ssh('uname -sr; systemd --version | head -1; id hthprovider20261018; cat /proc/1/comm')
    (evidence/'guest-facts.txt').write_bytes(facts)
    print(facts.decode(),flush=True)
    ssh('install -d -o root -g root -m 0755 '+guest_stage)
    stream=io.BytesIO()
    with tarfile.open(fileobj=stream,mode='w') as archive:
        for key,entry in artifacts.items():
            source=Path(entry['path']); info=tarfile.TarInfo(key)
            info.size=source.stat().st_size; info.uid=info.gid=0; info.mode=0o755
            with source.open('rb') as f: archive.addfile(info,f)
    ssh('tar xf - -C '+guest_stage,input=stream.getvalue())
    observed=ssh('sha256sum '+guest_stage+'/managed '+guest_stage+'/hearth-guest-launcher '+guest_stage+'/hearth-guest-fixture')
    (evidence/'guest-artifact-hashes.txt').write_bytes(observed)
    for line in observed.decode().splitlines():
        digest,path=line.split(); assert artifacts[Path(path).name]['sha256']==digest
    bus_artifact=os.environ.get('HEARTH_GUEST_BUS_ARTIFACT')
    if bus_artifact:
        bus=Path(bus_artifact)
        assert bus==bus_candidate/'ubuntu-bus-prerequisite-1.14.10-4ubuntu4.1'
        manifest=json.loads((bus/'manifest.json').read_text())
        for package in manifest['packages']:
            blob=bus/'packages'/Path(package['Filename']).name
            assert hashlib.sha256(blob.read_bytes()).hexdigest()==package['SHA256']
        ssh('test ! -e /usr/bin/dbus-daemon && test ! -e /usr/lib/systemd/system/dbus.service')
        ssh('tar --no-same-owner -xf - -C /',input=(bus/'prerequisite-root.tar').read_bytes())
        libs=io.BytesIO()
        with tarfile.open(fileobj=libs,mode='w') as archive:
            for entry in manifest['runtime_libraries']:
                source=bus/'runtime-libraries'/entry['soname']
                assert hashlib.sha256(source.read_bytes()).hexdigest()==entry['sha256']
                info=tarfile.TarInfo(entry['soname']);info.uid=info.gid=0;info.mode=0o644;info.size=source.stat().st_size
                with source.open('rb') as f:archive.addfile(info,f)
        library_stage='/var/lib/hearth-provider-qualification/bus-libraries'
        ssh('install -d -o root -g root -m 0755 '+library_stage)
        ssh('tar --no-same-owner -xf - -C '+library_stage,input=libs.getvalue())
        import shlex
        for entry in manifest['runtime_libraries']:
            soname=entry['soname'];assert '/' not in soname and all(c.isalnum() or c in '._-' for c in soname)
            dest='/usr/lib/aarch64-linux-gnu/'+soname
            ssh('if ! test -e '+shlex.quote(dest)+'; then install -o root -g root -m 0644 '+shlex.quote(library_stage+'/'+soname)+' '+shlex.quote(dest)+'; fi')
        activated=ssh('systemd-sysusers /usr/lib/sysusers.d/dbus.conf && systemd-tmpfiles --create /usr/lib/tmpfiles.d/dbus.conf && dbus-uuidgen --ensure=/var/lib/dbus/machine-id && systemctl daemon-reload && systemctl start dbus.socket && systemctl start dbus.service && systemctl is-active dbus.service',timeout=30)
        (evidence/'bus-activation.txt').write_bytes(activated)
        (evidence/'bus-prerequisite-manifest.json').write_text(json.dumps(manifest,indent=2))
        print('Explicit offline bus prerequisite:',activated.decode().strip(),flush=True)
    command='env HEARTH_TEST_UID=25000 HEARTH_ROOT_LAUNCHER_BIN='+guest_stage+'/hearth-guest-launcher HEARTH_ROOT_FIXTURE_BIN='+guest_stage+'/hearth-guest-fixture '+guest_stage+'/managed --ignored --test-threads=1'
    diagnostic_commands={
      'pid1-unit-probe': 'systemd-run --quiet --wait --pipe --unit=hearth-provider-diagnostic --property=PrivateNetwork=yes --property=PrivateTmp=yes --property=ProtectControlGroups=yes --property=ProtectProc=invisible --property=NoNewPrivileges=yes -- /usr/bin/true; systemctl show hearth-provider-diagnostic --property=LoadState,Result,ExecMainCode,ExecMainStatus,StatusErrno; systemctl reset-failed hearth-provider-diagnostic',
      'namespace-probe': 'unshare --net /usr/bin/true; printf "network-status=%s\\n" "$?"; unshare --mount /usr/bin/true; printf "mount-status=%s\\n" "$?"',
      'cgroup-probe': 'cat /proc/self/cgroup; cat /sys/fs/cgroup/cgroup.controllers; findmnt /sys/fs/cgroup; systemd-run --version | head -1',
    }
    for label,probe in diagnostic_commands.items():
        checked=subprocess.run(hh+['machine','ssh',name,'--',probe],capture_output=True,timeout=20)
        body=checked.stdout+checked.stderr
        (evidence/(label+'.txt')).write_bytes(body)
        print(label,'exit',checked.returncode,body.decode(errors='replace')[-5000:],flush=True)
    only_diagnostics=os.environ.get('HEARTH_GUEST_DIAGNOSTICS_ONLY')=='1'
    if only_diagnostics:
        result=None
    else:
        result=subprocess.run(hh+['machine','ssh',name,'--',command],capture_output=True,timeout=180)
    if result is None:
        print('Diagnostic-only guest probe; managed tests not rerun',flush=True)
    else:
        (evidence/'managed-guest.log').write_bytes(result.stdout+result.stderr)
        print(result.stdout.decode(errors='replace'),flush=True)
    journal=subprocess.run(hh+['machine','ssh',name,'--',"journalctl -b --no-pager -n 100 -o cat --grep 'hearth-provider|NAMESPACE|Failed.*namespace|Failed.*credential|Failed.*BPF'"],capture_output=True,timeout=15)
    diagnostic=journal.stdout+journal.stderr
    (evidence/'guest-unit-diagnostics.txt').write_bytes(diagnostic)
    print(diagnostic.decode(errors='replace')[-10000:],flush=True)
    capabilities=ssh("cat /proc/self/cgroup; cat /sys/fs/cgroup/cgroup.controllers; findmnt /sys/fs/cgroup; systemd-run --version | head -1")
    (evidence/'guest-cgroup-facts.txt').write_bytes(capabilities)
    resources=ssh('printf "fixture-processes="; pgrep -u 25000 | wc -l; printf "fixture-units="; systemctl list-units --all --plain --no-legend "hearth-provider-test-*.service" | wc -l')
    (evidence/'guest-cleanup.txt').write_bytes(resources)
    print(resources.decode(),flush=True)
    assert b'fixture-processes=0' in resources and b'fixture-units=0' in resources
    if result is not None:
        assert result.returncode==0,'actual guest supervisor suite failed'
        assert b'running 16 tests' in result.stdout and b'16 passed; 0 failed; 0 ignored' in result.stdout
finally:
    if created:
        rpc({'op':'stop','name':name})
        rpc({'op':'delete','name':name})
    if owned_pool:
        run(['zpool','destroy',pool]); backing.unlink()
        if state.exists(): shutil.rmtree(state)
    clean=json.loads(run(['ip','-j','link','show']))
    assert not [i for i in clean if i['ifname'].startswith('hth')],'guest TAP cleanup incomplete'
    assert subprocess.run(['pgrep','-x','firecracker'],capture_output=True).returncode==1,'VMM cleanup incomplete'
    (evidence/'host-cleanup.txt').write_text('owned pool/state/backing removed; no VMM or hth TAP remains\n')
    print('Evidence preserved',evidence,flush=True)
