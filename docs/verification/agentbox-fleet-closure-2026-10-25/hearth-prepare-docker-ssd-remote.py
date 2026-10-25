from pathlib import Path
import importlib.util,json,os,time,tomllib
s=importlib.util.spec_from_file_location('q','/var/lib/hearth-abx01a16/closure-bin/qualify.py');q=importlib.util.module_from_spec(s);s.loader.exec_module(q)
root=Path('/var/lib/hearth-closure-6101aac8cbb0');q.SQL_CONFIG=root/'control.toml'
raw=(root/'control.toml').read_text();config=tomllib.loads(raw)
assert len(config['fleet']['projects'])==3
backup=root/'control-before-ssd3.toml';assert not backup.exists();backup.write_text(raw);backup.chmod(0o600)
project=dict(config['fleet']['projects'][0]);project['repository']='/home/alice/project-ssd3'
raw+='\n[[fleet.projects]]\n'+''.join(k+' = '+json.dumps(v)+'\n' for k,v in project.items())
assert len(tomllib.loads(raw)['fleet']['projects'])==4
(root/'control.toml').write_text(raw);(root/'control.toml').chmod(0o600)
q.unit('hearth-closure-control-6101aac8cbb0',[str(q.BIN/'hearth-control'),'--config',str(root/'control.toml'),'serve'])
q.wait_api();data=json.loads((root/'identity.json').read_text());deadline=time.monotonic()+120
while q.sql(data['database'],"SELECT count(*) FROM fleet_environments WHERE NOT (joined AND state IN ('stopped','destroyed'))")!='0':
    assert time.monotonic()<deadline,'predecessor cleanup has not settled'
    time.sleep(1)
assert q.sql(data['database'],"SELECT count(*) FROM fleet_runs WHERE state='active'")=='0'
env={**os.environ,'XDG_CONFIG_HOME':str(root/'cli')}
head=q.command([q.BIN/'hearth','ssh','closure/canonical','--','test ! -e /home/alice/project-ssd3 && git clone --no-hardlinks --template= /home/alice/project /home/alice/project-ssd3 && git -C /home/alice/project-ssd3 config user.name Alice && git -C /home/alice/project-ssd3 config user.email alice@example.test && git -C /home/alice/project-ssd3 rev-parse HEAD'],env=env).decode().strip()
assert head==data['seed']
prompt=(root/'coordinator-prompt.txt').read_text()+'''
Fleet work runs asynchronously. After enqueuing both items and checking status
once, yield while workers run. Do not busy-poll fleet_status or loop short sleeps.
This qualification operator supplies bounded progress messages; when work is
still pending, report that and end your turn. A final progress message will ask
for review once both items integrate. Preserve budget for review and completion.
'''
promptfile=root/'coordinator-prompt-ssd-yield.txt';assert not promptfile.exists();promptfile.write_text(prompt);promptfile.chmod(0o600)
q.record(root,'identity-before-ssd3',data)
data.update(repo='/home/alice/project-ssd3',prompt_file=promptfile.name,provider_condition='Docker root on whole-file-verified durable Mac SSD via encrypted loopback NBD; original HDD disk retained; API30s lease60s budget200000 unchanged')
q.record(root,'identity',data)
print('fresh canonical seed and stopped/joined predecessors verified; finite prompt avoids busy polling',flush=True)
