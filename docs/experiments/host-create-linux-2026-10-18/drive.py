from pathlib import Path
import io, json, subprocess, tarfile

root = Path('/Users/cno/hearth')
out = Path('/private/tmp/hearth-host-linux-smoke-20261018')
vm = '/home/cno.guest/hearth-create-smoke-20261018'
started = False
try:
    subprocess.run(['limactl', 'start', 'fcnest'], check=True)
    started = True
    subprocess.run(['limactl','shell','fcnest','--','mkdir',vm],check=True)
    files = [(root/'target/aarch64-unknown-linux-musl/release/hearth-host','hearth-host')]
    files += [(out/name,name) for name in ('helper.py','shim.py','run-smoke.py','provenance.json')]
    for source,name in files:
        with source.open('rb') as data:
            subprocess.run(['limactl','shell','fcnest','--','sh','-c','cat > '+vm+'/'+name],stdin=data,check=True)
    subprocess.run(['limactl','shell','fcnest','--','chmod','+x',vm+'/hearth-host',vm+'/shim.py'],check=True)
    print('RUNNING REAL LINUX/ZFS SMOKE',flush=True)
    proc = subprocess.Popen(['limactl','shell','fcnest','--','sudo','python3',vm+'/run-smoke.py'],
                            stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True)
    with (out/'run.log').open('w') as log:
        for line in proc.stdout:
            print(line,end='',flush=True)
            log.write(line);log.flush()
    code = proc.wait()
    print('SMOKE_EXIT='+str(code),flush=True)
    (out/'smoke-exit.txt').write_text(str(code)+'\n')
finally:
    if started:
        try:
            result = subprocess.run(['limactl','shell','fcnest','--','sudo','tar','-czf','-','-C',vm,'evidence'],capture_output=True)
            if result.returncode == 0:
                with tarfile.open(fileobj=io.BytesIO(result.stdout),mode='r:gz') as archive:
                    archive.extractall(out/'results',filter='data')
                print('EVIDENCE SAVED',flush=True)
                status_path=out/'results/evidence/cleanup.json'
                if status_path.exists() and all(json.loads(status_path.read_text()).values()):
                    subprocess.run(['limactl','shell','fcnest','--','sudo','rm','-rf',vm],check=True)
                    print('ISOLATED VM DIRECTORY REMOVED',flush=True)
                else:
                    print('CLEANUP NEEDS INSPECTION; isolated directory retained',flush=True)
            else:
                print('Evidence capture failed: '+result.stderr.decode(errors='replace'),flush=True)
            result=subprocess.run(['limactl','shell','fcnest','--','sudo','fstrim','-v','/'],capture_output=True,text=True)
            (out/'trim.txt').write_text(result.stdout+result.stderr)
            print(result.stdout+result.stderr,flush=True)
            result=subprocess.run(['limactl','shell','fcnest','--','df','-h','/'],capture_output=True,text=True)
            (out/'disk-final.txt').write_text(result.stdout+result.stderr)
            print(result.stdout+result.stderr,flush=True)
        finally:
            subprocess.run(['limactl','stop','fcnest'],check=True)
            result=subprocess.run(['limactl','list','fcnest','--json'],capture_output=True,text=True,check=True)
            full=json.loads(result.stdout)
            status={key:full[key] for key in ('name','status','arch','cpus','memory','disk')}
            (out/'vm-final.json').write_text(json.dumps(status,indent=2)+'\n')
            assert status['status']=='Stopped'
            print('FCNEST VERIFIED STOPPED',flush=True)

raise SystemExit(code)
