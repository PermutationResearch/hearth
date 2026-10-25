from pathlib import Path
import importlib.util,json,os,tomllib
s=importlib.util.spec_from_file_location('q','/var/lib/hearth-abx01a16/closure-bin/qualify.py');q=importlib.util.module_from_spec(s);s.loader.exec_module(q)
root=Path('/var/lib/hearth-closure-6101aac8cbb0');lab=q.LAB
provenance=json.loads((q.BIN/'provenance.json').read_text());assert provenance['commit']=='59664c8de24c3a1ef71b1b1797f5ae7009ff987b'
config=tomllib.loads((root/'control-health-prepared.toml').read_text())
abx=config['fleet']['agentbox'];hub=abx['base_url'].rstrip('/');hubtoken=Path(abx['token_file']).read_text().strip()
health=q.request(hub,'/health',token=hubtoken);assert health['version']=='0.33.0' and health['apiVersion']=='v1'
jobs=q.request(hub,'/jobs',token=hubtoken)['jobs'];assert not any(j['status'] in ['queued','running'] for j in jobs)
docker=[lab/'tooling/docker/docker','--host=unix://'+str(lab/'run/docker.sock')]
inventory=[json.loads(line) for line in q.command(docker+['container','ls','--all','--no-trunc','--format','{{json .}}']).decode().splitlines()]
assert not any(x['State']=='running' for x in inventory)
retained=json.loads((root/'operator-stopped-final-workers.json').read_text())
assert {x['container_id'] for x in retained}<={x['ID'] for x in inventory},'cold-copy engine must retain known diagnostic identities'
q.record(root,'health-realm-provider-preflight',dict(health=health,jobs=len(jobs),active_jobs=0,inventory=inventory,known_diagnostics_preserved=True))
raw=(root/'control-health-prepared.toml').read_text();project=dict(config['fleet']['projects'][0]);project['repository']='/home/alice/project-health'
raw+='\n[[fleet.projects]]\n'+''.join(k+' = '+json.dumps(v)+'\n' for k,v in project.items())
assert len(tomllib.loads(raw)['fleet']['projects'])==5
old=json.loads((root/'identity.json').read_text());assert old['database']=='hearth_closure_6101aac8cbb0'
q.record(root,'identity-before-health',old)
(root/'control.toml').write_text(raw);(root/'control.toml').chmod(0o600)
q.SQL_CONFIG=root/'control.toml'
assert q.sql('hearth_closure_6101aac8cbb0_health','SELECT (SELECT count(*) FROM threads)+(SELECT count(*) FROM fleet_runs)+(SELECT count(*) FROM machine_tasks)')=='0'
q.unit('hearth-closure-control-6101aac8cbb0',[str(q.BIN/'hearth-control'),'--config',str(root/'control.toml'),'serve'])
q.wait_api()
env={**os.environ,'XDG_CONFIG_HOME':str(root/'cli')}
head=q.command([q.BIN/'hearth','ssh','closure/canonical','--','test ! -e /home/alice/project-health && git clone --no-hardlinks --template= /home/alice/project /home/alice/project-health && git -C /home/alice/project-health config user.name Alice && git -C /home/alice/project-health config user.email alice@example.test && git -C /home/alice/project-health rev-parse HEAD'],env=env).decode().strip()
assert head==old['seed']
data=dict(old);data.pop('coordinator')
data.update(database='hearth_closure_6101aac8cbb0_health',previous_database=old['database'],previous_coordinators=old.get('previous_coordinators',[])+[old['coordinator']],repo='/home/alice/project-health',source_commit=provenance['commit'],qualification_bootstrap='fresh isolated ledger; existing admitted realm and certificate ledger only; all failed histories retained in previous database',provider_condition='stock AgentBox0.33; lightweight health pin; durable SSD Docker/database; API30s lease60s budget200000 unchanged')
q.record(root,'identity',data)
print('fresh isolated ledger, real existing person/machine, exact binary, preserved diagnostics, and canonical seed verified',flush=True)
