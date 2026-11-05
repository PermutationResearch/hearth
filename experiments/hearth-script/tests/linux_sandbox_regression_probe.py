import json, subprocess, time, traceback, sys
ROOT = '/mnt/seed/'
def invoke(path, data):
    p=subprocess.run([ROOT+path, '134217728'],input=json.dumps(data).encode(),capture_output=True,timeout=10)
    assert p.returncode == 0, (path,p.returncode,p.stderr)
    return json.loads(p.stdout)
def filters(pid):
    with open(f'/proc/{pid}/status') as f:
        return int(next(line.split(':')[1] for line in f if line.startswith('Seccomp_filters:')))
def check_runner(path, expected):
    parent=filters('self')
    child=subprocess.Popen([ROOT+path,'134217728'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    try:
        deadline=time.monotonic()+3
        while time.monotonic()<deadline:
            if child.poll() is not None:
                raise AssertionError((path,child.returncode,child.stderr.read()))
            n=filters(child.pid)
            if n>parent:
                break
            time.sleep(.02)
        if expected:
            assert n>parent, (path,parent,n)
        else:
            assert n==parent, (path,parent,n)
    finally:
        child.kill(); child.communicate(timeout=5)
try:
    good=subprocess.run([ROOT+'good'],capture_output=True,timeout=10)
    assert good.returncode==0 and b'HEARTH_SANDBOX_PROBE_PASS' in good.stdout, (good.returncode,good.stdout,good.stderr)
    for filename, message in [('msock',b'socket must be denied'),('mopen',b'openat must fail with EPERM'),('mexec',b'execve must fail with EPERM')]:
        p=subprocess.run([ROOT+filename],capture_output=True,timeout=10)
        assert p.returncode != 0 and message in p.stderr, (filename,p.returncode,p.stderr)
        print('HEARTH_MUTANT_CAUGHT '+filename,flush=True)
    check_runner('runn',True)
    check_runner('mrun',False)
    print('HEARTH_MUTANT_CAUGHT missing_filter',flush=True)
    request={'op':'start','cell_id':7,'source':'const r = await tools.search({query: "open"}); return r;','fuel':100}
    a=invoke('runn',request); b=invoke('runn',request)
    assert a['status']=='call' and a['snapshot']==b['snapshot'] and a['sha256']==b['sha256']
    done=invoke('runn',{'op':'resume','cell_id':7,'snapshot':a['snapshot'],'sha256':a['sha256'],'call_id':a['call']['id'],'result':[1,2]})
    assert done['status']=='done' and done['result']==[1,2]
    assert invoke('runn',{'op':'start','cell_id':8,'source':'return 1;','fuel':0})['status']=='fuel_exhausted'
    print('HEARTH_SANDBOX_REGRESSION_PASS',flush=True)
except BaseException:
    print('HEARTH_SANDBOX_REGRESSION_FAIL',flush=True)
    traceback.print_exc(); sys.exit(1)
