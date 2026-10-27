#!/usr/bin/env python3
"""Opt-in autonomous-wakeup real-model/native Heartbox gate, using production public APIs.

Run on the private Control host, never against a production realm. Root prepares
an empty migrated database, isolated Control state/session/CLI config, genuine
pinned host enrollment, clean imported image and exact committed binaries.
This driver never imports images, creates pools, edits serving config, resets
history, invents model replies or creates machine tasks/Fleet rows itself.

Commands: allocate MANIFEST; seed MANIFEST; qualify MANIFEST; observe MANIFEST;
final-review MANIFEST; settle MANIFEST; export MANIFEST. allocate creates a new
team/canonical through public API. seed emits fleet-fragment.toml; root installs
that fragment and restarts only private Control before qualify. See manifest
requirements in Configuration. All run evidence is private under manifest.root.
"""
import argparse
import base64
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import stat
import subprocess
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
import uuid

VERIFY = 'PYTHONDONTWRITEBYTECODE=1 python3 acceptance.py'
BUDGET = 350000
TERMINAL_ITEMS = {'failed', 'uncertain', 'cancelled'}
QUIESCENT_THREADS = {'idle', 'waiting_budget'}
README = '''# Text and byte-size utilities
Implement slug.py exposing slugify(str): casefold, NFKD transliteration to ASCII,
non-alphanumeric runs become one hyphen; strip edge hyphens; preserve length.
Implement sizes.py exposing parse_size(str): nonnegative integer bytes, or a
decimal number with B/KiB/MiB/GiB (case-insensitive, surrounding whitespace).
Require an integral byte result and reject malformed/negative/unsupported units
with ValueError. No external dependencies. Existing acceptance.py is immutable.
Commit your in-scope implementation and report test evidence.
'''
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


def utc():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def private_file(path):
    p = Path(path)
    require(p.is_absolute() and p.is_file() and not p.is_symlink(), 'private file must be an absolute regular path')
    require(stat.S_IMODE(p.stat().st_mode) & 0o077 == 0, 'private file must deny group/other access')
    return p


class CommandFailure(RuntimeError):
    def __init__(self, program, result):
        super().__init__(f'{Path(program).name} failed with exit {result.returncode}')
        self.program = Path(program).name
        self.result = result


def command(argv, *, data=None, env=None, cwd=None, timeout=180):
    result = subprocess.run([str(x) for x in argv], input=data, env=env,
                            cwd=cwd, capture_output=True, timeout=timeout)
    if result.returncode:
        # Do not print command text, environment, SQL, model payload or tokens.
        raise CommandFailure(str(argv[0]), result)
    return result.stdout


class Configuration:
    """Trusted private JSON supplied by root; credentials are paths only.

    Required: root (existing private empty evidence directory), base_url (private
    loopback Control), control_config (private TOML), token_file, cli_config_home,
    control_bin, cli_bin, source_commit, control_sha256, cli_sha256, database,
    team, canonical_name, login, uid, repository, artifact_root, model,
    heartbox {image,vcpus,mem_mib,...}, host_name (enrolled registry name), and
    host_rpc_argv (exact pinned SSH/forced-RPC argv or trusted host-wrapper rpc).
    The latter must accept one JSON request on stdin and emit the production
    {ok,result} envelope. No shell expansion is used. Root is responsible for
    its binding to the enrolled host; every observed resource must match it.

    Optional request_timeout_secs (default180, max900), observer_secs (1500,
    max1800), poll_secs (1, min0.25/max5). Exact token values never belong here.
    """
    def __init__(self, filename):
        self.path = private_file(filename)
        self.d = json.loads(self.path.read_text())
        required = {'root', 'base_url', 'control_config', 'token_file', 'cli_config_home',
                    'control_bin', 'cli_bin', 'source_commit', 'control_sha256',
                    'cli_sha256', 'database', 'team', 'canonical_name', 'login', 'uid',
                    'repository', 'artifact_root', 'model', 'heartbox', 'host_name',
                    'host_rpc_argv'}
        require(required <= self.d.keys(), 'manifest lacks required configuration fields')
        self.root = Path(self.d['root'])
        require(self.root.is_absolute() and self.root.is_dir() and not self.root.is_symlink(), 'root must already be a private directory')
        require(stat.S_IMODE(self.root.stat().st_mode) & 0o077 == 0, 'root must deny group/other access')
        self.control = private_file(self.d['control_config'])
        self.token_path = private_file(self.d['token_file'])
        parsed = urllib.parse.urlparse(self.d['base_url'])
        require(parsed.scheme == 'http' and parsed.hostname in {'127.0.0.1', 'localhost', '::1'} and not parsed.username and not parsed.password and parsed.path in {'', '/'}, 'Control URL must be private loopback')
        self.base = self.d['base_url'].rstrip('/')
        for name in ['team', 'canonical_name', 'login', 'database']:
            require(re.fullmatch(r'[a-z_][a-z0-9_-]{0,62}', self.d[name]) is not None, 'invalid manifest identity')
        require(2000 <= self.d['uid'] <= 59999, 'admitted qualification UID is out of range')
        require(self.d['repository'].startswith('/home/' + self.d['login'] + '/') and self.d['artifact_root'].startswith('/home/' + self.d['login'] + '/'), 'paths must be under the admitted home')
        require(not self.d['artifact_root'].startswith(self.d['repository'].rstrip('/') + '/') and self.d['artifact_root'] != self.d['repository'], 'artifacts must stay outside source')
        require(re.fullmatch(r'[a-f0-9]{40}', self.d['source_commit']) is not None, 'exact source commit required')
        require(isinstance(self.d['host_rpc_argv'], list) and self.d['host_rpc_argv'] and all(isinstance(a, str) and '\0' not in a for a in self.d['host_rpc_argv']), 'fixed host RPC argv required')
        self.request_timeout = self.d.get('request_timeout_secs', 180)
        self.observer_secs = self.d.get('observer_secs', 1500)
        self.poll_secs = self.d.get('poll_secs', 1)
        require(1 <= self.request_timeout <= 900 and 60 <= self.observer_secs <= 1800 and .25 <= self.poll_secs <= 5, 'finite bounded timings required')
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.check_binaries()

    def check_binaries(self):
        for name in ['control', 'cli']:
            p = Path(self.d[name + '_bin'])
            require(p.is_absolute() and p.is_file(), 'exact production binary required')
            require(sha(p.read_bytes()) == self.d[name + '_sha256'], 'binary provenance hash mismatch')

    def record(self, name, value):
        target = self.root / (name + '.json')
        temporary = self.root / ('.' + name + '.tmp')
        with temporary.open('w') as stream:
            os.chmod(temporary, 0o600)
            json.dump(value, stream, indent=2)
            stream.write('\n')
            stream.flush()
            os.fsync(stream.fileno())
        temporary.replace(target)

    def bytes(self, name, value):
        target = self.root / name
        if target.exists():
            require(target.is_file() and target.read_bytes() == value, 'refuse changing existing run artifact')
            return
        with target.open('xb') as stream:
            os.chmod(target, 0o600)
            stream.write(value)

    def identity(self):
        return json.loads((self.root / 'identity.json').read_text())

    def api(self, endpoint, body=None):
        headers = {'Content-Type': 'application/json', 'Authorization': 'Bearer ' + self.token_path.read_text().strip()}
        req = urllib.request.Request(self.base + endpoint, headers=headers,
                                     data=None if body is None else json.dumps(body).encode())
        try:
            with self.opener.open(req, timeout=self.request_timeout) as response:
                result = response.read()
                return json.loads(result) if result else None
        except urllib.error.HTTPError as error:
            raise RuntimeError(f'private Control HTTP {error.code} for {endpoint.split("?")[0]}') from None

    def sql(self, query):
        connection = tomllib.loads(self.control.read_text())['database_url']
        if connection.startswith(('postgres://', 'postgresql://')):
            u = urllib.parse.urlparse(connection)
            parts = {'host': u.hostname or '', 'port': str(u.port or 5432),
                     'user': urllib.parse.unquote(u.username or ''),
                     'password': urllib.parse.unquote(u.password or ''),
                     'dbname': urllib.parse.unquote(u.path.lstrip('/'))}
            require(not u.query, 'use an explicit libpq DSN when connection options are required')
        else:
            parts = dict(x.split('=', 1) for x in shlex.split(connection))
        require(parts.get('dbname') == self.d['database'], 'private database name mismatch')
        allowed = {'host': 'PGHOST', 'port': 'PGPORT', 'user': 'PGUSER', 'password': 'PGPASSWORD', 'dbname': 'PGDATABASE', 'sslmode': 'PGSSLMODE'}
        require(parts.keys() <= allowed.keys(), 'unsupported private DSN option')
        env = {**os.environ, **{allowed[k]: v for k, v in parts.items()}}
        return command(['psql', '-X', '-qAt', '-v', 'ON_ERROR_STOP=1'],
                       data=query.encode(), env=env, timeout=60).decode().strip()

    def guest(self, script, data=None):
        target = self.d['team'] + '/' + self.d['canonical_name']
        return command([self.d['cli_bin'], 'ssh', target, '--', script], data=data,
                       env={**os.environ, 'XDG_CONFIG_HOME': self.d['cli_config_home']},
                       timeout=self.request_timeout)

    def rpc(self, op, name):
        require(op in {'show', 'resource_presence'}, 'observer RPC must be read-only')
        value = json.loads(command(self.d['host_rpc_argv'],
                           data=(json.dumps({'op': op, 'name': name}) + '\n').encode(), timeout=60))
        require(value.get('ok') is True and 'result' in value, 'host RPC refused; no state/absence conclusion')
        return value['result']


def fresh_ledger(c):
    require(c.sql('SELECT (SELECT count(*) FROM threads)+(SELECT count(*) FROM fleet_runs)+(SELECT count(*) FROM machine_tasks)') == '0', 'fresh realm ledger required; do not reset or replay earlier runs')


def allocate(c):
    require(not (c.root / 'identity.json').exists(), 'existing identity requires inspection, never replay allocation')
    fresh_ledger(c)
    require(c.sql('SELECT count(*) FROM teams') == '0' and c.sql('SELECT count(*) FROM machines') == '0', 'allocate only in an empty private realm')
    c.record('allocation-intent', {'at': utc(), 'team': c.d['team'], 'name': c.d['canonical_name'], 'image': c.d['heartbox']['image']})
    c.api('/api/v1/teams', {'slug': c.d['team'], 'name': 'Private live native fleet qualification'})
    machine = c.api('/api/v1/teams/' + c.d['team'] + '/machines',
                    {'name': c.d['canonical_name'], 'image': c.d['heartbox']['image'],
                     'vcpus': 1, 'mem_mib': c.d['heartbox']['mem_mib'],
                     'disk_gib': c.d['heartbox'].get('disk_gib')})
    c.record('identity', {'machine': str(uuid.UUID(machine['id'])), 'host_machine': machine['host_machine_name'],
                        'team': c.d['team'], 'database': c.d['database'], 'repo': c.d['repository'],
                        'source_commit': c.d['source_commit'], 'scope': 'live built-in coordinator; two native Firecracker workers; public APIs; OIDC login not qualified'})
    print(json.dumps({'phase': 'canonical allocated', 'machine': machine['id']}), flush=True)


def seed(c):
    fresh_ledger(c)
    d = c.identity()
    require('seed' not in d, 'seed already exists; inspect rather than reinitialize')
    view = c.api('/api/v1/teams/' + c.d['team'] + '/machines/' + c.d['canonical_name'])
    if view['state'] != 'running':
        c.api('/api/v1/teams/' + c.d['team'] + '/machines/' + c.d['canonical_name'] + '/start', {})
    identity = c.guest('id -u; id -un; printenv HOME').decode().splitlines()
    require(identity == [str(c.d['uid']), c.d['login'], '/home/' + c.d['login']], 'person-bound canonical UID/login/HOME mismatch')
    c.record('canonical-person', {'identity': identity, 'at': utc()})
    staging = c.root / 'seed'
    staging.mkdir(mode=0o700)
    (staging / 'README.md').write_text(README)
    (staging / 'acceptance.py').write_text(ACCEPTANCE)
    command(['git', 'init', '--template=', '-b', 'main', staging])
    command(['git', '-C', staging, 'add', 'README.md', 'acceptance.py'])
    command(['git', '-C', staging, '-c', 'user.name=Qualification', '-c', 'user.email=qualification@example.test', 'commit', '-m', 'Qualification seed'])
    head = command(['git', '-C', staging, 'rev-parse', 'HEAD']).decode().strip()
    bundle = command(['git', '-C', staging, 'bundle', 'create', '-', '--all'])
    transfer = '/home/' + c.d['login'] + '/.hearth-qualification-seed-' + uuid.uuid4().hex + '.bundle'
    repo = shlex.quote(c.d['repository'])
    c.guest('set -eu; umask 077; test ! -e ' + repo + '; cat > ' + shlex.quote(transfer)
            + '; git clone --template= ' + shlex.quote(transfer) + ' ' + repo
            + '; rm -- ' + shlex.quote(transfer), bundle)
    c.guest('git -C ' + repo + ' config user.name Qualification; git -C ' + repo + ' config user.email qualification@example.test')
    require(c.guest('git -C ' + repo + ' rev-parse HEAD').decode().strip() == head, 'canonical seed transfer mismatch')
    d.update(seed=head, seed_files={'README.md': sha(README.encode()), 'acceptance.py': sha(ACCEPTANCE.encode())})
    c.record('identity', d)
    native = c.d['heartbox']
    require(native.keys() <= {'image', 'vcpus', 'mem_mib', 'disk_gib', 'region'}, 'only native placement fields allowed')
    fragment = '[fleet]\nlease_secs = 60\ntick_secs = 1\nmax_workers = 2\n\n[fleet.heartbox]\n'
    fragment += ''.join(k + ' = ' + json.dumps(v) + '\n' for k, v in native.items())
    fragment += '\n[[fleet.projects]]\n' + ''.join(k + ' = ' + json.dumps(v) + '\n' for k, v in {'machine': d['machine'], 'repository': c.d['repository'], 'seed_head': head, 'artifact_root': c.d['artifact_root']}.items())
    c.bytes('fleet-fragment.toml', fragment.encode())
    c.bytes('seed.bundle', bundle)
    print(json.dumps({'phase': 'seed ready; root must install native fleet fragment and restart private Control', 'seed': head}), flush=True)


def check_fleet_binding(c, d):
    config = tomllib.loads(c.control.read_text())
    fleet = config['fleet']
    require(fleet['max_workers'] == 2 and fleet['heartbox'] == c.d['heartbox'], 'private native runtime binding mismatch')
    require(fleet['lease_secs'] == 60 and fleet['tick_secs'] == 1, 'qualification lease/tick binding mismatch')
    require(fleet['projects'] == [{'machine': d['machine'], 'repository': c.d['repository'], 'seed_head': d['seed'], 'artifact_root': c.d['artifact_root']}], 'single exact project binding required')
    require(config.get('default_model') == c.d['model'], 'private model route differs from manifest')
    require(config.get('background_compaction', False) is False, 'background compaction must remain disabled')


def qualify(c):
    fresh_ledger(c)
    d = c.identity()
    require('coordinator' not in d, 'coordinator already allocated; do not replay')
    check_fleet_binding(c, d)
    repo = shlex.quote(c.d['repository'])
    require(c.guest('git -C ' + repo + ' rev-parse HEAD').decode().strip() == d['seed'], 'canonical HEAD differs from seed')
    require(c.guest('git -C ' + repo + ' status --porcelain').strip() == b'', 'canonical must be clean')
    prompt = f'''Implement the utilities specified in README.md in {c.d['repository']}.
Use Hearth's disposable fleet for two independent tasks with disjoint file scopes
and at most two concurrent workers. Decompose and write the machine tasks yourself.
Create one fleet targeting refs/heads/main; verify each combined candidate with
{VERIFY}
Use max_parallel=2, max_attempts=1 and timeout_secs=900.
Keep README.md and acceptance.py unchanged. Workers must commit their changes.
You coordinate, inspect and review; do not implement files on the canonical machine.
After enqueuing both tasks, yield once with a brief progress report; do not poll in
loops or use shell sleeps. Hearth will resume this thread with a system fleet
notification once both admitted items settle. No operator completion message
will be supplied. On that system notification, inspect fleet_status.
After both publications, inspect the source, run acceptance.py --complete, seal the
fleet with fleet_complete and report the commits and correctness evidence.
This is a private native qualification; no credentials, deployments, cloud spending
or recursive agents are authorized. Resource-spending tool approvals are handled
by the operator within the fixed two-worker, one-attempt scope.
'''
    c.bytes('coordinator-prompt.txt', prompt.encode())
    # Persist a creation intent before the one non-replayable public request.
    c.record('coordinator-intent', {'at': utc(), 'source_commit': c.d['source_commit'], 'budget': BUDGET})
    thread = c.api('/api/v1/teams/' + c.d['team'] + '/machines/' + c.d['canonical_name'] + '/threads',
                   {'title': 'Live native two-worker qualification', 'message': prompt, 'mode': 'auto',
                    'workdir': c.d['repository'], 'model': c.d['model'], 'token_budget': BUDGET})
    d['coordinator'] = str(uuid.UUID(thread['id']))
    c.record('identity', d)
    print(json.dumps({'phase': 'live coordinator created', 'coordinator': d['coordinator']}), flush=True)
    observe(c)


def snapshot(c, coordinator):
    thread = str(uuid.UUID(coordinator))
    scope = "SELECT id FROM fleet_runs WHERE coordinator='" + thread + "'"
    attempts = 'SELECT a.id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id IN (' + scope + ')'
    statement = "SELECT json_build_object('runs',(SELECT json_agg(r) FROM fleet_runs r WHERE r.id IN (" + scope + ")),'items',(SELECT json_agg(i) FROM fleet_items i WHERE i.run_id IN (" + scope + ")),'attempts',(SELECT json_agg(a) FROM fleet_attempts a WHERE a.id IN (" + attempts + ")),'environments',(SELECT json_agg(e) FROM fleet_environments e WHERE e.attempt_id IN (" + attempts + ")),'integrations',(SELECT json_agg(g) FROM fleet_integrations g WHERE g.attempt_id IN (" + attempts + ")))"
    value = json.loads(c.sql(statement))
    return {k: v or [] for k, v in value.items()}


def model_rows(c, coordinator, s):
    ids = [str(uuid.UUID(coordinator))] + [str(uuid.UUID(a['worker_thread'])) for a in s['attempts'] if a.get('worker_thread')]
    return json.loads(c.sql("SELECT coalesce(json_agg(t),'[]'::json) FROM model_calls_accounted t WHERE thread_id IN (" + ','.join("'" + x + "'" for x in ids) + ')'))


def approve(c, d, calls, s):
    for call in calls:
        if call['state'] != 'pending_approval':
            continue
        args, tool = call['arguments'], call['tool']
        if tool == 'fleet_create':
            require(not s['runs'], 'only one fresh fleet create may be approved')
            require(args['repo'] == c.d['repository'] and args['target_ref'] == 'refs/heads/main' and args['verify'] == [VERIFY], 'fleet target/check exceeds authorization')
            require(args.get('max_parallel', 2) == 2 and args.get('max_attempts', 2) == 1 and args.get('timeout_secs', 3600) == 900, 'fleet admission must preserve exact qualification limits')
        elif tool == 'fleet_enqueue':
            history_path = c.root / 'operator-approvals.json'
            history = json.loads(history_path.read_text()) if history_path.exists() else []
            admitted = {i['task_id']: tuple(i['paths']) for i in s['items']}
            for h in history:
                if h['tool'] == 'fleet_enqueue':
                    admitted[h['arguments']['task']] = tuple(h['arguments']['paths'])
            require(call['call_id'] not in {h['call_id'] for h in history}, 'approved call unexpectedly pending again; inspect before replay')
            require(isinstance(args['task'], int) and args['task'] > 0 and args['task'] not in admitted and len(admitted) < 2, 'enqueue exceeds distinct bounded tasks')
            require(tuple(args['paths']) not in admitted.values(), 'enqueue overlaps an already approved scope')
            require(len(s['runs']) == 1 and str(uuid.UUID(args['run'])) == s['runs'][0]['id'] and s['runs'][0]['state'] == 'active', 'enqueue belongs to another/nonactive fleet')
            require(args['paths'] in [['slug.py'], ['sizes.py']] and len(s['items']) < 2, 'enqueue exceeds two disjoint scopes')
            require(all(i['paths'] != args['paths'] for i in s['items']), 'duplicate path task is not authorized')
        else:
            raise RuntimeError('pending outside tool exceeds preauthorization: ' + tool)
        c.api('/api/v1/threads/' + d['coordinator'] + '/tool-calls/' + call['call_id'] + '/approve', {})
        # Refetch authority after every approval; two pending enqueues may be in one reply.
        s = snapshot(c, d['coordinator'])
        path = c.root / 'operator-approvals.json'
        approvals = json.loads(path.read_text()) if path.exists() else []
        approvals.append({'at': utc(), 'call_id': call['call_id'], 'tool': tool, 'arguments': args})
        c.record('operator-approvals', approvals)


def native_resources(c, s):
    resources = []
    for e in s['environments']:
        require(e['backend'] == 'heartbox', 'retired/non-native backend observed')
        if not e.get('resource_id'):
            continue
        resource = str(uuid.UUID(e['resource_id']))
        require(resource == e['attempt_id'], 'native resource must be exact attempt UUID')
        rows = json.loads(c.sql("SELECT coalesce(json_agg(x),'[]'::json) FROM (SELECT m.id,m.host_machine_name,h.name AS host_name FROM machines m JOIN hosts h ON h.id=m.host_id WHERE m.id='" + resource + "') x"))
        if not rows:
            continue  # Deleted catalog rows do not prove provider absence.
        require(len(rows) == 1 and rows[0]['host_name'] == c.d['host_name'], 'resource is not on the qualified enrolled host')
        resources.append({'attempt': e['attempt_id'], 'resource': resource, 'owner': e['ownership_name'], 'host_machine': rows[0]['host_machine_name']})
    if resources:
        path = c.root / 'native-resources.json'
        known = {x['resource']: x for x in json.loads(path.read_text())} if path.exists() else {}
        for r in resources:
            require(r['resource'] not in known or known[r['resource']] == r, 'native identity changed')
            known[r['resource']] = r
        c.record('native-resources', list(known.values()))
    return resources


def observe_overlap(c, d, s, resources, calls):
    path = c.root / 'native-overlap.json'
    if path.exists() or len(resources) != 2 or len(s['environments']) != 2 or any(e['state'] != 'ready' for e in s['environments']):
        return
    # Two complete rounds with stable PID/dataset demonstrate a common running
    # interval rather than trusting two isolated catalog observations.
    try:
        before = [c.rpc('show', x['host_machine']) for x in resources]
        if any(v['power']['state'] != 'running' for v in before):
            return
        after = [c.rpc('show', x['host_machine']) for x in resources]
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as error:
        # Cleanup may legitimately win the observation race. This is no absence
        # proof: retain the inconclusive probe and require actual overlap later.
        c.record('overlap-probe-inconclusive', {'at': utc(), 'error_type': type(error).__name__, 'resource_ids': [r['resource'] for r in resources]})
        return
    if any(v['power']['state'] != 'running' for v in after):
        return
    require(len({v['power']['pid'] for v in before}) == 2 and len({v['dataset'] for v in before}) == 2, 'workers must have distinct VMM processes/disks')
    if any(a['power']['pid'] != b['power']['pid'] or a['dataset'] != b['dataset'] for a, b in zip(before, after)):
        return
    c.record('native-overlap', {'at': utc(), 'resources': resources, 'before': before, 'after': after,
                              'worker_model_activity': {x['resource']: [m for m in calls if m['thread_id'] == x['attempt']] for x in resources},
                              'scope': 'two exact native VMMs running over a common observation interval; model calls recorded separately'})


def settle(c):
    d = c.identity()
    if 'coordinator' not in d:
        return
    s = snapshot(c, d['coordinator'])
    outcomes = []
    for run in s['runs']:
        if run['state'] == 'active':
            c.api('/api/v1/fleets/' + run['id'] + '/cancel', {})
            outcomes.append({'fleet_cancel_requested': run['id']})
    # Fleet cancellation comes first, fencing dispatcher before thread stop.
    view = c.api('/api/v1/threads/' + d['coordinator'])
    if view['state'] not in QUIESCENT_THREADS:
        c.api('/api/v1/threads/' + d['coordinator'] + '/cancel', {})
        outcomes.append({'coordinator_cancel_requested': d['coordinator']})
    c.record('settle-requested', {'at': utc(), 'outcomes': outcomes, 'warning': 'requests are not proof of native stop; inspect/export retained state'})


def observe(c):
    d = c.identity()
    require('coordinator' in d, 'no coordinator identity')
    stop = time.monotonic() + c.observer_secs
    last = None
    try:
        while time.monotonic() < stop:
            view = c.api('/api/v1/threads/' + d['coordinator'])
            tools = c.api('/api/v1/threads/' + d['coordinator'] + '/tool-calls')
            s = snapshot(c, d['coordinator'])
            require(len(s['runs']) <= 1 and len(s['items']) <= 2 and len(s['attempts']) <= 2, 'qualification cardinality exceeded')
            c.record('coordinator', view)
            c.record('coordinator-tool-calls', tools)
            c.record('fleet-snapshot', s)
            approve(c, d, tools, s)
            calls = model_rows(c, d['coordinator'], s)
            c.record('model-calls', calls)
            usage = {k: sum(m.get(k) or 0 for m in calls) for k in ['input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens']}
            c.record('usage-observation', {'at': utc(), 'parent_tokens_used': view['tokens_used'], 'token_budget': view['token_budget'], 'reported': usage,
                                        'scope': 'parent-chain accounting; concurrent in-flight calls are not strictly reserved; monetary cost not inferred from zero configured prices'})
            resources = native_resources(c, s)
            observe_overlap(c, d, s, resources, calls)
            require(not any(i['state'] in TERMINAL_ITEMS for i in s['items']), 'fleet item failed/uncertain/cancelled')
            require(view['state'] != 'waiting_budget', 'coordinator stopped at budget guard')
            require(not any(m['outcome'] in {'error', 'cancelled', 'abandoned'} for m in calls), 'model call failure recorded; qualification stops for inspection')
            if view['state'] == 'idle' and s['runs'] and s['runs'][0]['state'] == 'completed' and len(s['items']) == 2 and all(e['joined'] and e['state'] == 'destroyed' for e in s['environments']) and len(s['environments']) == 2:
                final_review(c)
                return
            shape = (view['state'], [i['state'] for i in s['items']], [e['state'] for e in s['environments']])
            if shape != last:
                print(json.dumps({'phase': 'observed', 'thread': shape[0], 'items': shape[1], 'environments': shape[2]}), flush=True)
                last = shape
            time.sleep(c.poll_secs)
        raise RuntimeError('bounded native qualification deadline exceeded')
    except BaseException as error:
        c.record('failed-observer', {'at': utc(), 'error_type': type(error).__name__, 'reason': str(error), 'success': False})
        try:
            settle(c)
        finally:
            export(c)
        raise


def export(c):
    # Only the fresh private realm is exported, no production sessions/users/keys.
    # Keep immutable raw calls plus the same late-usage-accounted view public
    # model ledger readers use (migration0050); abandoned calls may gain usage.
    for table in ['threads', 'thread_events', 'thread_tool_calls', 'model_calls', 'model_calls_accounted', 'fleet_runs', 'fleet_items', 'fleet_attempts', 'fleet_environments', 'fleet_integrations', 'fleet_events', 'machine_tasks']:
        rows = json.loads(c.sql("SELECT coalesce(json_agg(t),'[]'::json) FROM " + table + ' t'))
        c.record('export-' + table, rows)


def final_review(c):
    d = c.identity()
    s = snapshot(c, d['coordinator'])
    require(c.api('/api/v1/threads/' + d['coordinator'])['state'] == 'idle', 'coordinator must finish its final review turn')
    coordinator_terminal = c.sql("SELECT e.kind FROM thread_events e WHERE e.thread_id='" + d['coordinator'] + "' AND e.kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped') AND e.seq>coalesce((SELECT max(m.seq) FROM thread_events m WHERE m.thread_id=e.thread_id AND m.kind='fleet.ready'),0) ORDER BY e.seq DESC LIMIT 1")
    require(coordinator_terminal == 'turn.completed', 'coordinator final review did not complete successfully')
    events = json.loads(c.sql("SELECT coalesce(json_agg(e ORDER BY e.seq),'[]'::json) FROM thread_events e WHERE thread_id='" + d['coordinator'] + "'"))
    inputs = [e for e in events if e['kind'] == 'user.message']
    wakes = [e for e in events if e['kind'] == 'fleet.ready']
    require(len(inputs) == 1 and inputs[0]['actor_kind'] == 'user', 'exactly one original person message required')
    require(not (c.root / 'completion-update.json').exists(), 'operator completion updates are forbidden')
    require(len(wakes) == 1 and wakes[0]['actor_kind'] == 'system' and wakes[0]['actor_user'] is None, 'one attributable autonomous system wakeup required')
    wake = wakes[0]
    require(wake['payload']['run'] == s['runs'][0]['id'] and wake['payload']['items'] == 2 and wake['payload']['outcomes']['integrated'] == 2, 'wakeup must aggregate exactly this two-worker publication')
    after = json.loads(c.sql("SELECT coalesce(json_agg(t),'[]'::json) FROM thread_tool_calls t WHERE thread_id='" + d['coordinator'] + "' AND reply_seq>" + str(wake['seq'])))
    done = [x for x in after if x['state'] == 'done']
    require(any(x['tool'] == 'fleet_status' for x in done), 'coordinator must inspect current fleet state after waking')
    require(any(x['tool'] == 'fleet_complete' for x in done), 'coordinator must seal after the autonomous wakeup')
    require(any(x['tool'] in {'read_file', 'bash'} for x in done), 'post-wakeup source inspection required')
    c.record('autonomous-wakeup', {'event': wake, 'initial_person_messages': len(inputs), 'operator_completion_updates': 0, 'post_wakeup_tools': [x['tool'] for x in done]})
    require(len(s['runs']) == 1 and s['runs'][0]['state'] == 'completed', 'fleet is not completed')
    require(len(s['items']) == len(s['attempts']) == len(s['environments']) == 2 and all(i['state'] == 'integrated' for i in s['items']), 'exactly two integrated attempts required')
    require(sorted(i['paths'] for i in s['items']) == [['sizes.py'], ['slug.py']], 'unexpected scopes')
    require(all(e['state'] == 'destroyed' and e['joined'] for e in s['environments']), 'both native executions must join and be destroyed')
    overlap = json.loads((c.root / 'native-overlap.json').read_text())
    require({x['resource'] for x in overlap['resources']} == {e['resource_id'] for e in s['environments']}, 'overlap belongs to another run')
    published = sorted([i for i in s['integrations'] if i['state'] == 'published'], key=lambda i: i['published_at'])
    require(len(published) == 2 and all(i['state'] in {'published', 'superseded'} for i in s['integrations']), 'exactly two serial publications and no unresolved integration history required')
    require(published[0]['expected_head'] == d['seed'] and published[1]['expected_head'] == published[0]['candidate_head'], 'publication head chain is not serial from seed')
    repo = shlex.quote(c.d['repository'])
    complete = c.guest('cd ' + repo + ' && ' + VERIFY + ' --complete')
    for name, digest in d['seed_files'].items():
        require(sha(c.guest('cat -- ' + shlex.quote(c.d['repository'] + '/' + name))) == digest, 'immutable seed file changed')
    require(c.guest('git -C ' + repo + ' status --porcelain').strip() == b'', 'canonical working tree is not clean')
    require(c.guest('git -C ' + repo + ' rev-parse HEAD').decode().strip() == published[1]['candidate_head'], 'canonical head differs from final publication')
    paths = c.guest('git -C ' + repo + ' diff --name-only ' + d['seed'] + '..HEAD').decode().splitlines()
    require(sorted(paths) == ['sizes.py', 'slug.py'], 'unexpected canonical changed files')
    c.bytes('independent-complete-acceptance.txt', complete)
    c.bytes('published.diff', c.guest('git -C ' + repo + ' diff ' + d['seed'] + '..HEAD'))
    resources = json.loads((c.root / 'native-resources.json').read_text())
    require(len(resources) == 2, 'exact retained physical resource mapping required')
    absent = []
    for resource in resources:
        presence = c.rpc('resource_presence', resource['host_machine'])
        require(presence is False, 'exact native resource still present or response ambiguous')
        absent.append({**resource, 'resource_presence': presence, 'at': utc()})
    calls = model_rows(c, d['coordinator'], s)
    require(any(m['thread_id'] == d['coordinator'] and m['outcome'] == 'ok' for m in calls), 'live coordinator model usage missing')
    receipts = []
    for a in s['attempts']:
        require(a['worker_thread'] == a['id'] and a['receipt'] is not None, 'worker/receipt identity mismatch')
        require(any(m['thread_id'] == a['worker_thread'] and m['outcome'] == 'ok' for m in calls), 'live worker model usage missing')
        parent = c.sql("SELECT parent_thread_id::text FROM threads WHERE id='" + str(uuid.UUID(a['worker_thread'])) + "'")
        require(parent == d['coordinator'], 'worker budget/parent chain mismatch')
        terminal = c.sql("SELECT kind FROM thread_events WHERE thread_id='" + str(uuid.UUID(a['worker_thread'])) + "' AND kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped') ORDER BY seq DESC LIMIT 1")
        require(terminal == 'turn.completed', 'worker has no authoritative successful terminal event')
        receipt = a['receipt']
        item = next(i for i in s['items'] if i['active_attempt'] == a['id'])
        proposal = {'task': item['task_id'], 'attempt': a['id'], 'epoch': a['epoch'], 'base': a['base_head'], 'head': a['proposal_head'], 'allowed_paths': item['paths']}
        require(sha(json.dumps(proposal, ensure_ascii=False, separators=(',', ':')).encode()) == receipt['manifest_sha256'], 'independent proposal manifest digest mismatch')
        require(receipt['attempt'] == a['id'] and receipt['epoch'] == a['epoch'], 'receipt attempt/epoch mismatch')
        for key in ['bundle_path', 'receipt_path']:
            require(receipt[key].startswith(c.d['artifact_root'].rstrip('/') + '/'), 'receipt leaves durable canonical artifact root')
        bundle = c.guest('cat -- ' + shlex.quote(receipt['bundle_path']))
        disk = c.guest('cat -- ' + shlex.quote(receipt['receipt_path']))
        require(len(bundle) == receipt['bundle_bytes'] and sha(bundle) == receipt['bundle_sha256'] and json.loads(disk) == receipt, 'durable proposal receipt/checksum mismatch after deletion')
        c.bytes(a['id'] + '-proposal.bundle', bundle)
        c.bytes(a['id'] + '-receipt.json', disk)
        receipts.append(receipt)
    require(c.sql("SELECT count(*) FROM machine_tasks") == '2' and c.sql("SELECT count(*) FROM machine_tasks WHERE status='done'") == '2', 'fresh realm must contain only the two completed managed tasks')
    # Tasks and enqueues must have come from the live coordinator, never setup code.
    tools = c.api('/api/v1/threads/' + d['coordinator'] + '/tool-calls')
    require(sum(x['tool'] == 'task_add' and x['state'] == 'done' for x in tools) == 2, 'coordinator did not independently create exactly two tasks')
    require(sum(x['tool'] == 'fleet_enqueue' and x['state'] == 'done' for x in tools) == 2, 'coordinator did not enqueue both tasks')
    require(not any(x['tool'] in {'write_file', 'edit_file'} and x['state'] == 'done' for x in tools), 'coordinator directly edited canonical source')
    c.record('native-absence', absent)
    c.record('publication-chain', published)
    c.record('verified-receipts', receipts)
    export(c)
    c.record('terminal', {'at': utc(), 'success': True, 'source_commit': c.d['source_commit'], 'coordinator': d['coordinator'], 'fleet': s['runs'][0]['id'], 'final_head': published[-1]['candidate_head'], 'operator_completion_updates': 0, 'autonomous_wakeup_seq': wake['seq'], 'integration_history_count': len(s['integrations']), 'source_review_required': 'Inspect published.diff and coordinator tool journal; acceptance does not replace code review', 'budget_scope': f'{BUDGET} initial parent threshold; no strict reservation across simultaneous model calls; actual usage exported'})
    print(json.dumps({'phase': 'composed native gate passed; source diff and coordinator journal retained for review', 'final_head': published[-1]['candidate_head']}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['allocate', 'seed', 'qualify', 'observe', 'final-review', 'settle', 'export'])
    parser.add_argument('manifest', help='mode-0600 private JSON, never credential values in argv')
    args = parser.parse_args()
    config = Configuration(args.manifest)
    actions = {'allocate': allocate, 'seed': seed, 'qualify': qualify, 'observe': observe, 'final-review': final_review, 'settle': settle, 'export': export}
    try:
        actions[args.action](config)
    except CommandFailure as error:
        # Raw process output stays only in the protected evidence directory,
        # never in the terminal exception or a public verification summary.
        config.record('command-failure-' + uuid.uuid4().hex, {'at': utc(), 'action': args.action, 'program': error.program, 'exit': error.result.returncode, 'stdout_base64': base64.b64encode(error.result.stdout).decode(), 'stderr_base64': base64.b64encode(error.result.stderr).decode()})
        raise


if __name__ == '__main__':
    main()
