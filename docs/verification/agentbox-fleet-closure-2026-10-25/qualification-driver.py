#!/usr/bin/env python3
"""Private, opt-in composed Hearth qualification. Run as root in the dedicated lab.

Uses production binaries/SSH admission and real model/AgentBox services. It seeds
only an isolated operator/session; OIDC sign-in itself is outside this gate.
Every resource and failed run is retained; this script never broad-prunes.
"""
import hashlib
import json
import os
from pathlib import Path
import secrets
import shlex
import socket
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
import uuid

LAB = Path('/var/lib/hearth-abx01a16')
BIN = LAB / 'closure-bin'
HH = '/usr/local/libexec/hearth-abx01a16/hearth-host'
PORT = 17980
SSH_PORT = 17922
BASE = f'http://127.0.0.1:{PORT}'
SQL_CONFIG = None


def command(args, *, data=None, cwd=None, env=None, timeout=300):
    result = subprocess.run([str(x) for x in args], input=data, cwd=cwd,
                            env=env, capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(f'{args[0]} exited {result.returncode}: '
                           + result.stderr.decode(errors='replace')[-3000:])
    return result.stdout


def private(path, data):
    with path.open('x', encoding='utf-8') as stream:
        os.chmod(path, 0o600)
        stream.write(data)


def record(root, name, value):
    path = root / (name + '.json')
    tmp = root / ('.' + name + '.tmp')
    tmp.write_text(json.dumps(value, indent=2) + '\n')
    os.chmod(tmp, 0o600)
    tmp.replace(path)


def request(base, endpoint, body=None, token=None):
    headers = {'Content-Type': 'application/json'}
    if token:
        headers['Authorization'] = 'Bearer ' + token
    req = urllib.request.Request(base + endpoint, headers=headers,
                                 data=None if body is None else json.dumps(body).encode())
    with urllib.request.urlopen(req, timeout=180) as response:
        raw = response.read()
        return json.loads(raw) if raw else None


def sql(db, query):
    if SQL_CONFIG is not None:
        connection=tomllib.loads(SQL_CONFIG.read_text())['database_url']
        parts=dict(x.split('=',1) for x in shlex.split(connection))
        assert parts['dbname']==db
        names={'host':'PGHOST','port':'PGPORT','user':'PGUSER','password':'PGPASSWORD','dbname':'PGDATABASE'}
        env={**os.environ,**{names[k]:v for k,v in parts.items()}}
        return command(['psql','-X','-qAt','-v','ON_ERROR_STOP=1'],data=query.encode(),env=env).decode().strip()
    return command(['runuser', '-u', 'postgres', '--', 'psql', '-X', '-qAt',
                    '-v', 'ON_ERROR_STOP=1', '-d', db], data=query.encode()).decode().strip()


def unit(name, args, **properties):
    argv = ['systemd-run', '--quiet', '--collect', '--unit=' + name]
    for key, value in properties.items():
        argv += ['--property=' + key + '=' + str(value)]
    command(argv + ['--'] + list(args))


def wait_api():
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        try:
            request(BASE, '/api/v1/me')
        except urllib.error.HTTPError as error:
            if error.code == 401:
                return
        except OSError:
            pass
        time.sleep(1)
    raise RuntimeError('isolated control plane did not become ready')


def config_text(root, db, subject, model, password, fleet=None):
    oidc_issuer=tomllib.loads(Path('/home/cno.guest/hearth-live/control.toml').read_text())['oidc']['issuer']
    text = f'''state_dir = {json.dumps(str(root / 'state'))}
database_url = "host=127.0.0.1 user={db} dbname={db} password={password}"
listen = "127.0.0.1:{PORT}"
public_url = "{BASE}"
hearth_host_bin = {json.dumps(str(root / 'host-wrapper'))}
guest_route = "host"
default_model = "live"
compressor_model = "live"
thread_lease_secs = 60
idle_sweep_secs = 60
usage_sample_secs = 60
[oidc]
issuer = {json.dumps(oidc_issuer)}
client_id = "hearth"
client_secret_file = {json.dumps(str(root / 'oidc-unused-secret'))}
[[instance_admins]]
subject = "{subject}"
[[models]]
'''
    settings = dict(model)
    settings.update(name='live', max_output_tokens=4096, timeout_secs=120)
    for key, value in settings.items():
        if value is not None:
            text += key + ' = ' + json.dumps(value) + '\n'
    if fleet:
        for section in ['fleet', 'fleet.agentbox', 'fleet.io']:
            part = fleet
            if '.' in section:
                part = fleet[section.split('.')[1]]
            text += '\n[' + section + ']\n'
            for key, value in part.items():
                if not isinstance(value, (dict, list)):
                    text += key + ' = ' + json.dumps(value) + '\n'
        for project in fleet['projects']:
            text += '\n[[fleet.projects]]\n'
            for key, value in project.items():
                text += key + ' = ' + json.dumps(value) + '\n'
    return text


def setup():
    assert os.geteuid() == 0
    for port in [PORT, SSH_PORT]:
        with socket.socket() as check:
            check.bind(('127.0.0.1', port))
    assert os.statvfs(LAB).f_bavail * os.statvfs(LAB).f_frsize >= 16 * 1024**3
    suffix = uuid.uuid4().hex[:12]
    # SSH's root forced-command trust requires root-owned ancestors. Keep the
    # control/host state outside the unprivileged AgentBox operator's directory.
    root = Path('/var/lib') / ('hearth-closure-' + suffix)
    root.mkdir(mode=0o700)
    db = 'hearth_closure_' + suffix
    pool = 'hearthclosure' + suffix
    subject = 'closure-' + suffix
    provenance=json.loads((BIN/'provenance.json').read_text())
    assert hashlib.sha256((BIN/'hearth-control').read_bytes()).hexdigest()==provenance['control_sha256']
    data = dict(root=str(root), database=db, pool=pool, subject=subject,
                source_commit=provenance['commit'],
                model_route='user-selected existing ChatGPT bridge; private exception',
                scope='real built-in reasoning + AgentBox Docker + Firecracker canonical',
                authentication='isolated local operator/session bootstrap; OIDC not qualified')
    record(root, 'identity', data)
    password = secrets.token_hex(32)
    sql('postgres', f"CREATE ROLE {db} LOGIN PASSWORD '{password}' VALID UNTIL '{time.strftime('%Y-%m-%d %H:%M:%S+00', time.gmtime(time.time()+7200))}';")
    command(['runuser', '-u', 'postgres', '--', 'createdb', '-O', db, db])
    bridge = tomllib.loads(Path('/home/cno.guest/hearth-live/control.toml').read_text())
    model = next(x for x in bridge['models'] if x['name'] == bridge['default_model'])
    private(root / 'oidc-unused-secret', secrets.token_hex(24))
    private(root / 'database-password', password)
    private(root / 'control.toml', config_text(root, db, subject, model, password))
    hc = [str(BIN / 'hearth-control'), '--config', str(root / 'control.toml')]
    command(hc + ['migrate'])
    # Immutable identity is allocated by production machine admission, not rewritten.
    user = str(uuid.uuid4())
    token = secrets.token_urlsafe(40)
    digest = hashlib.sha256(token.encode()).hexdigest()
    oidc_issuer=bridge['oidc']['issuer'];assert "'" not in oidc_issuer
    sql(db, f"INSERT INTO users(id,oidc_issuer,oidc_subject,email,email_verified) VALUES('{user}','{oidc_issuer}','{subject}','alice@example.test',true); INSERT INTO sessions(id,user_id,token_sha256,expires_at,kind) VALUES('{uuid.uuid4()}','{user}','{digest}',clock_timestamp()+interval '2 hours','cli');")
    private(root / 'session-token', token)
    cli = root / 'cli' / 'hearth'
    cli.mkdir(parents=True, mode=0o700)
    private(cli / 'session.json', json.dumps(dict(server=BASE, token=token,
            expires_at_unix=int(time.time()) + 7200, email='alice@example.test')))
    data.update(user=user)
    record(root, 'identity', data)
    # Fresh pool and root. No adoption of earlier failed helper imports.
    hostroot = root / 'host'
    hostroot.mkdir(mode=0o700)
    backing = root / 'pool.img'
    with backing.open('xb') as file:
        os.chmod(backing, 0o600)
        file.truncate(8 * 1024**3)
    record(root, 'pool-intent', dict(pool=pool, backing=str(backing)))
    command(['zpool', 'create', pool, str(backing)])
    record(root, 'pool-created', dict(pool=pool, guid=command(['zpool','get','-H','-o','value','guid',pool]).decode().strip()))
    finish_setup(root, data)


def finish_setup(root, data):
    pool = data['pool']
    suffix = pool.removeprefix('hearthclosure')
    hostroot = root / 'host'
    hc = [str(BIN / 'hearth-control'), '--config', str(root / 'control.toml')]
    assert not (hostroot / 'filesystem-incomplete.json').exists()
    assert not (root / 'sshd-key').exists()
    wrapper = '''#!/bin/bash
set -euo pipefail
set -a
source /etc/hearth/host.env
set +a
'''
    env = dict(HEARTH_ROOT=str(hostroot), HEARTH_POOL=pool,
        HEARTH_JAIL_BASE='/srv/hearth-abx01a16-jail',
        HEARTH_FILESYSTEM_WORKER='/usr/local/libexec/hearth-abx01a16/hearth-fs-worker',
        HEARTH_FILESYSTEM_RUNNER='/usr/local/libexec/hearth-abx01a16/hearth-filesystem-helper.py',
        HEARTH_FILESYSTEM_RUNTIME='/usr/local/libexec/hearth-abx01a16/filesystem-runtime')
    wrapper += ''.join('export ' + key + '=' + shlex.quote(value) + '\n' for key,value in env.items())
    wrapper += 'exec ' + shlex.quote(HH) + ' "$@"\n'
    if (root / 'host-wrapper').exists():
        (root / 'host-wrapper').write_text(wrapper)
    else:
        private(root / 'host-wrapper', wrapper)
    os.chmod(root / 'host-wrapper', 0o700)
    command([root / 'host-wrapper', 'image', 'import', 'nixos', '--os', 'nixos',
        '--kernel', LAB / 'images/nixos-vmlinux', '--rootfs-ext4',
        LAB / 'images/nixos-vsock-complete.ext4', '--size-gib', '4'], timeout=600)
    command(['ssh-keygen','-q','-t','ed25519','-N','','-f',root/'sshd-key'])
    enrollment = command(hc + ['host','enroll','local','--ssh',f'root@127.0.0.1:{SSH_PORT}',
                              '--host-key-file',str(root/'sshd-key.pub')]).decode()
    private(root / 'authorized_keys', enrollment.strip().splitlines()[-1] + '\n')
    private(root / 'sshd.conf', f'''Port {SSH_PORT}
ListenAddress 127.0.0.1
HostKey {root}/sshd-key
PidFile {root}/sshd.pid
AuthorizedKeysFile {root}/authorized_keys
PermitRootLogin forced-commands-only
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes yes
LogLevel VERBOSE
''')
    command(['/usr/sbin/sshd','-t','-f',root/'sshd.conf'])
    unit('hearth-closure-ssh-' + suffix, ['/usr/sbin/sshd','-D','-e','-f',str(root/'sshd.conf')])
    unit('hearth-closure-control-' + suffix, hc + ['serve'])
    finish_control(root,data)


def finish_control(root,data):
    wait_api()
    token = (root / 'session-token').read_text()
    request(BASE,'/api/v1/teams',dict(slug='closure',name='Private fleet qualification'),token)
    machine = request(BASE,'/api/v1/teams/closure/machines',dict(name='canonical',image='nixos',vcpus=1,mem_mib=768),token)
    data.update(machine=machine['id'], host_machine=machine['host_machine_name'])
    record(root,'identity',data)
    # Return after allocation, so a failure remains inspectable and restart-free.
    print(json.dumps(data),flush=True)


ACCEPTANCE = '''import importlib.util
import pathlib
import sys

root = pathlib.Path(__file__).parent
present = [name for name in ("slug", "sizes") if (root / (name + ".py")).is_file()]
assert present, "candidate must implement at least one feature"
if "--complete" in sys.argv:
    assert len(present) == 2, "both features required for final acceptance"
for name in present:
    spec = importlib.util.spec_from_file_location(name, root / (name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    if name == "slug":
        cases = {"Hello, World!": "hello-world", "  a___b -- C  ": "a-b-c", "": "", "!!!": "", "Café déjà vu": "cafe-deja-vu", "Straße": "strasse", "a" * 200: "a" * 200}
        for value, expected in cases.items():
            assert module.slugify(value) == expected, (value, expected)
    else:
        cases = {"0": 0, "12 B": 12, "1KiB": 1024, "1.5 MiB": 1572864, "2GiB": 2147483648, " 4 kib ": 4096}
        for value, expected in cases.items():
            assert module.parse_size(value) == expected, (value, expected)
        for value in ("-1", "3MB", "nan", "1.1B", "", "1KiB junk"):
            try:
                module.parse_size(value)
            except ValueError:
                pass
            else:
                raise AssertionError("must reject " + repr(value))
print("acceptance passed:", ", ".join(present))
'''


def qualify(root):
    data = json.loads((root / 'identity.json').read_text())
    suffix = data['pool'].removeprefix('hearthclosure')
    token = (root / 'session-token').read_text()
    old = json.loads((LAB / 'qualification.json').read_text())
    hub = old['agentbox']['base_url'].rstrip('/')
    hub_token = Path(old['agentbox']['token_file']).read_text().strip()
    running = request(hub, '/system', token=hub_token)
    assert running['build']['version'] == '0.33.0'
    record(root, 'hub-build', running['build'])
    staging = root / 'staging'
    staging.mkdir(mode=0o700)
    # The hub and worker person are UID 2000; credentials are outside this seed.
    os.chmod(root, 0o711)
    (staging / 'README.md').write_text('''# Text and byte-size utilities
Implement slug.py exposing slugify(str): casefold, NFKD transliteration to ASCII,
non-alphanumeric runs become one hyphen; strip edge hyphens; preserve length.
Implement sizes.py exposing parse_size(str): nonnegative integer bytes, or a
decimal number with B/KiB/MiB/GiB (case-insensitive, surrounding whitespace).
Require an integral byte result and reject malformed/negative/unsupported units
with ValueError. No external dependencies. Existing acceptance.py is immutable.
Commit your in-scope implementation and report test evidence.
''')
    (staging / 'acceptance.py').write_text(ACCEPTANCE)
    command(['git','init','-b','main',staging])
    command(['git','-C',staging,'add','README.md','acceptance.py'])
    command(['git','-C',staging,'-c','user.name=Qualification','-c','user.email=qualification@example.test','commit','-m','Qualification seed'])
    seed = command(['git','-C',staging,'rev-parse','HEAD']).decode().strip()
    bundle = command(['git','-C',staging,'bundle','create','-','--all'])
    private(root / 'seed-head', seed)
    for directory, dirs, files in os.walk(staging):
        os.chown(directory,2000,2000)
        for name in files:
            os.chown(Path(directory)/name,2000,2000)
    project = request(hub, '/projects', dict(path=str(staging)), hub_token)
    record(root,'project-registered',project)
    # Preserve actual API response; an uncertain registration is never replayed.
    project_id = project['id']
    request(BASE,'/api/v1/teams/closure/machines/canonical/start',{},token)
    cli_env = {**os.environ,'XDG_CONFIG_HOME':str(root/'cli')}
    def guest(script, data=None):
        return command([BIN/'hearth','ssh','closure/canonical','--',script],
                       env=cli_env,data=data,timeout=300).decode()
    identity = guest('id -u; id -un; printenv HOME')
    assert identity.splitlines() == ['2000','alice','/home/alice'], identity
    record(root,'canonical-person',dict(identity=identity))
    guest('umask 077; cat > /home/alice/seed.bundle; git clone --template= /home/alice/seed.bundle /home/alice/project; rm /home/alice/seed.bundle',bundle)
    # Disable bytecode writes so verification leaves the immutable seed clean.
    guest("git -C /home/alice/project config user.name Alice; git -C /home/alice/project config user.email alice@example.test")
    fleet = dict(agentbox=old['agentbox'],io=old['io'],lease_secs=60,tick_secs=1,max_workers=2,
        projects=[dict(machine=data['machine'],repository='/home/alice/project',project_id=project_id,
                       staging_dir=str(staging),seed_head=seed,worker_workdir='/workspace',
                       artifact_root='/home/alice/.local/state/fleet-qualification')])
    fleet['io'] = dict(fleet['io'],project_dir=str(staging))
    bridge=tomllib.loads(Path('/home/cno.guest/hearth-live/control.toml').read_text())
    model=next(x for x in bridge['models'] if x['name']==bridge['default_model'])
    command(['systemctl','stop','hearth-closure-control-'+suffix])
    (root/'control.toml').write_text(config_text(root,data['database'],data['subject'],model,(root/'database-password').read_text(),fleet))
    unit('hearth-closure-control-'+suffix,[str(BIN/'hearth-control'),'--config',str(root/'control.toml'),'serve'])
    wait_api()
    prompt='''Implement the utilities specified in README.md in /home/alice/project.
Use Hearth's disposable fleet for two independent tasks, with disjoint file scopes
and at most two concurrent workers. Decompose and write the machine tasks yourself.
Create a fleet targeting refs/heads/main. Its verification must run
PYTHONDONTWRITEBYTECODE=1 python3 acceptance.py on each combined candidate.
Use max_attempts=1 and timeout_secs=900 for this bounded qualification.
Keep README.md and acceptance.py unchanged. Workers must commit their changes.
You coordinate, inspect, and review; do not implement files directly on the canonical machine.
After both verified publications, run the complete acceptance with --complete,
review the implementations, call fleet_complete, and report the published commits.
Approval for this private local two-worker run is preauthorized; spend gates are
still processed by the operator. No credentials, deployment, or cloud resources.
'''
    private(root/'coordinator-prompt.txt',prompt)
    thread=request(BASE,'/api/v1/teams/closure/machines/canonical/threads',dict(
        title='Live composed fleet qualification',message=prompt,mode='auto',
        workdir='/home/alice/project',model='live',token_budget=200000),token)
    data.update(coordinator=thread['id'],seed=seed,project=project_id)
    record(root,'identity',data)
    print(json.dumps(dict(root=str(root),coordinator=thread['id'],phase='live coordinator started')),flush=True)
    observe(root)


def observe(root):
    data=json.loads((root/'identity.json').read_text());token=(root/'session-token').read_text()
    thread=data['coordinator'];db=data['database'];deadline=time.monotonic()+1500
    approved=set();last=None;wakeups=0;last_wake=time.monotonic();overlap=False
    while time.monotonic()<deadline:
        view=request(BASE,'/api/v1/threads/'+thread,token=token)
        calls=request(BASE,'/api/v1/threads/'+thread+'/tool-calls',token=token)
        record(root,'coordinator',view);record(root,'coordinator-tool-calls',calls)
        state=view['state']
        # Concretize the user's preauthorization only for bounded fleet intents.
        for call in calls:
            if call['state']!='pending_approval' or call['call_id'] in approved:
                continue
            args=call['arguments'];tool=call['tool']
            if tool=='fleet_create':
                assert sql(db,"SELECT count(*) FROM fleet_runs WHERE coordinator='"+thread+"'")=='0'
                assert args['repo']==data.get('repo','/home/alice/project') and args['target_ref']=='refs/heads/main'
                assert args['verify']==['PYTHONDONTWRITEBYTECODE=1 python3 acceptance.py']
                assert args.get('max_parallel',2)<=2 and args.get('max_attempts',2)==1
                assert args.get('timeout_secs',3600)<=900
            elif tool=='fleet_enqueue':
                scopes=args['paths'];assert scopes in [['slug.py'],['sizes.py']]
                run_id=str(uuid.UUID(args['run']))
                assert sql(db,"SELECT count(*) FROM fleet_runs WHERE id='"+run_id+"' AND coordinator='"+thread+"' AND state='active'")=='1'
                n=int(sql(db,"SELECT count(*) FROM fleet_items i JOIN fleet_runs r ON r.id=i.run_id WHERE r.coordinator='"+thread+"'"))
                assert n<2
            else:
                raise RuntimeError('unapproved outside tool requested: '+tool)
            request(BASE,'/api/v1/threads/'+thread+'/tool-calls/'+call['call_id']+'/approve',{},token)
            approved.add(call['call_id']);record(root,'operator-approvals',sorted(approved))
        scope="SELECT id FROM fleet_runs WHERE coordinator='"+str(uuid.UUID(thread))+"'"
        attempts='SELECT a.id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id IN ('+scope+')'
        snapshot=sql(db,"SELECT json_build_object('runs',(SELECT json_agg(r) FROM fleet_runs r WHERE r.id IN ("+scope+")),'items',(SELECT json_agg(i) FROM fleet_items i WHERE i.run_id IN ("+scope+")),'attempts',(SELECT json_agg(a) FROM fleet_attempts a WHERE a.id IN ("+attempts+")),'environments',(SELECT json_agg(e) FROM fleet_environments e WHERE e.attempt_id IN ("+attempts+")),'integrations',(SELECT json_agg(g) FROM fleet_integrations g WHERE g.attempt_id IN ("+attempts+")))")
        status=json.loads(snapshot);record(root,'fleet-snapshot',status)
        if any(i['state'] in ['failed','uncertain','cancelled'] for i in status['items'] or []):
            record(root,'failed-observation-'+thread,status)
            for run in status['runs'] or []:
                if run['state']=='active':
                    request(BASE,'/api/v1/fleets/'+run['id']+'/cancel',{},token)
            current=request(BASE,'/api/v1/threads/'+thread,token=token)
            if current['state'] not in ['idle','waiting_budget']:
                try:
                    request(BASE,'/api/v1/threads/'+thread+'/cancel',{},token)
                except urllib.error.HTTPError as error:
                    if error.code!=409 or request(BASE,'/api/v1/threads/'+thread,token=token)['state'] not in ['idle','waiting_budget']:
                        raise
            raise RuntimeError('fleet attempt failed; stop this observer and settle the coordinator before another run')
        if len([e for e in status['environments'] or [] if e['state']=='ready'])==2 and not overlap:
            observations=[]
            for environment in status['environments']:
                container='agentbox-'+environment['ownership_name']
                raw=command([LAB/'tooling/docker/docker','--host=unix://'+str(LAB/'run/docker.sock'),
                    'inspect','--format','{{.Id}} {{.State.Running}}',container]).decode().split()
                observations.append(dict(resource=environment['resource_id'],owner=environment['ownership_name'],
                    container_id=raw[0],running=raw[1]=='true'))
            if all(x['running'] for x in observations):
                overlap=True;record(root,'real-docker-overlap',observations)
        shape=(state,[(i['state']) for i in status['items'] or []],[(e['state']) for e in status['environments'] or []])
        if shape!=last:
            print(json.dumps(dict(phase='observed',state=state,items=shape[1],environments=shape[2])),flush=True);last=shape
        if status['runs'] and status['runs'][0]['state']=='completed':
            assert len(status['items'])==2 and all(i['state']=='integrated' for i in status['items'])
            if all(e['state']=='destroyed' for e in status['environments'] or []):
                assert overlap or (root/'real-docker-overlap.json').exists(),'real concurrent worker observation missing'
                final_review(root,data,status)
                record(root,'terminal',dict(success=True,scope=data['scope']));return
        if state=='idle' and status['runs'] and time.monotonic()-last_wake>45 and (wakeups<7 or (wakeups==7 and all(i['state']=='integrated' for i in status['items'] or []))):
            request(BASE,'/api/v1/threads/'+thread+'/messages',dict(text='Please inspect fleet_status and continue the original task. If work is still running, report that; after integration, review the result, verify --complete and seal the fleet.'),token)
            wakeups+=1;last_wake=time.monotonic()
        time.sleep(2)
    raise RuntimeError('bounded qualification deadline exceeded; resources and database retained')


def final_review(root,data,status):
    env={**os.environ,'XDG_CONFIG_HOME':str(root/'cli')}
    def guest(script):
        script=script.replace('/home/alice/project',data.get('repo','/home/alice/project'))
        return command([BIN/'hearth','ssh','closure/canonical','--',script],env=env).decode()
    result=guest('cd /home/alice/project && PYTHONDONTWRITEBYTECODE=1 python3 acceptance.py --complete && git status --porcelain && git log --format="%H %P" '+data['seed']+'..HEAD && git diff --name-only '+data['seed']+'..HEAD')
    private(root/'independent-final-verification.txt',result)
    assert guest('git -C /home/alice/project status --porcelain').strip()==''
    paths=guest('git -C /home/alice/project diff --name-only '+data['seed']+'..HEAD').splitlines()
    assert sorted(paths)==['sizes.py','slug.py'],paths
    for name in paths:
        private(root/('published-'+name),guest('git -C /home/alice/project show HEAD:'+name))
    generations=sorted(status['integrations'],key=lambda x:x['published_at'] or '')
    published=[x for x in generations if x['state']=='published']
    assert len(published)==2
    assert published[0]['expected_head']==data['seed']
    assert published[1]['expected_head']==published[0]['candidate_head']
    assert guest('git -C /home/alice/project rev-parse HEAD').strip()==published[1]['candidate_head']
    for table in ['thread_events','thread_tool_calls','model_calls','fleet_events','machine_tasks']:
        # Preserve failed predecessors as well as the successful current run.
        rows=sql(data['database'],'SELECT coalesce(json_agg(t),\'[]\'::json) FROM '+table+' t')
        record(root,'export-'+table,json.loads(rows))
    observed=json.loads((root/'real-docker-overlap.json').read_text())
    assert len(observed)==2 and {x['resource'] for x in observed}=={e['resource_id'] for e in status['environments']},'overlap must belong to this exact run'
    inventory=command([LAB/'tooling/docker/docker','--host=unix://'+str(LAB/'run/docker.sock'),
        'container','ls','--all','--no-trunc','--format','{{.ID}}']).decode().splitlines()
    assert all(x['container_id'] not in inventory for x in observed),'observed provider resource remains'
    record(root,'real-docker-absence',dict(known_ids=[x['container_id'] for x in observed],present=False))
    record(root,'publication-chain',published)


def retry_live(root,commit,fresh=False):
    assert len(commit)==40 and all(c in '0123456789abcdef' for c in commit)
    provenance=json.loads((BIN/'provenance.json').read_text())
    assert provenance['commit']==commit
    assert hashlib.sha256((BIN/'hearth-control').read_bytes()).hexdigest()==provenance['control_sha256']
    data=json.loads((root/'identity.json').read_text());token=(root/'session-token').read_text()
    assert sql(data['database'],"SELECT count(*) FROM fleet_runs WHERE state='active'")=='0'
    assert sql(data['database'],"SELECT count(*) FROM fleet_environments WHERE NOT (joined AND state IN ('stopped','destroyed'))")=='0'
    if fresh:
        assert sql(data['database'],'SELECT (SELECT count(*) FROM threads)+(SELECT count(*) FROM fleet_runs)+(SELECT count(*) FROM machine_tasks)')=='0'
    else:
        assert request(BASE,'/api/v1/threads/'+data['coordinator'],token=token)['state'] in ['idle','waiting_budget']
        prior=str(uuid.UUID(data['coordinator']))
        assert sql(data['database'],"SELECT count(*) FROM threads WHERE id='"+prior+"' AND lease_owner IS NULL AND lease_expires_at IS NULL")=='1'
    env={**os.environ,'XDG_CONFIG_HOME':str(root/'cli')}
    head=command([BIN/'hearth','ssh','closure/canonical','--',
        'git -C '+data.get('repo','/home/alice/project')+' rev-parse HEAD'],env=env).decode().strip()
    assert head==data['seed']
    if not fresh:
        record(root,'previous-live-'+data['coordinator'],data)
        data['previous_coordinators']=data.get('previous_coordinators',[])+[data['coordinator']]
    data['source_commit']=commit
    thread=request(BASE,'/api/v1/teams/closure/machines/canonical/threads',dict(
        title='Live composed fleet after verified fixes',message=(root/data.get('prompt_file','coordinator-prompt.txt')).read_text().replace('/home/alice/project',data.get('repo','/home/alice/project')),
        mode='auto',workdir=data.get('repo','/home/alice/project'),model='live',token_budget=200000),token)
    data['coordinator']=thread['id'];record(root,'identity',data)
    print(json.dumps(dict(coordinator=thread['id'],source_commit=commit,phase='fresh live coordinator started')),flush=True)
    observe(root)


if __name__ == '__main__':
    if sys.argv[1:] == ['setup']:
        setup()
    elif len(sys.argv) == 3 and sys.argv[1] == 'resume-setup':
        root = Path(sys.argv[2])
        assert root.parent == Path('/var/lib') and root.name.startswith('hearth-closure-')
        finish_setup(root, json.loads((root / 'identity.json').read_text()))
    elif len(sys.argv)==3 and sys.argv[1] in ['qualify','observe']:
        root=Path(sys.argv[2]);assert root.parent==Path('/var/lib') and root.name.startswith('hearth-closure-')
        SQL_CONFIG=root/'control.toml'
        (qualify if sys.argv[1]=='qualify' else observe)(root)
    elif len(sys.argv)==3 and sys.argv[1]=='finish-control':
        root=Path(sys.argv[2]);assert root.parent==Path('/var/lib') and root.name.startswith('hearth-closure-')
        SQL_CONFIG=root/'control.toml'
        finish_control(root,json.loads((root/'identity.json').read_text()))
    elif len(sys.argv)==4 and sys.argv[1] in ['retry-live','fresh-live']:
        root=Path(sys.argv[2]);assert root.parent==Path('/var/lib') and root.name.startswith('hearth-closure-')
        SQL_CONFIG=root/'control.toml'
        retry_live(root,sys.argv[3],fresh=sys.argv[1]=='fresh-live')
    else:
        raise SystemExit('usage: qualify-live-fleet.py setup')
