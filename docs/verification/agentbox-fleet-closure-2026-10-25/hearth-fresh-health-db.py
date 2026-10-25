from pathlib import Path
import os,subprocess,json,hashlib
pg=Path('/private/tmp/hearth-fleet-pg-01a16eaa')
env={**os.environ,'PGHOST':'127.0.0.1','PGPORT':'55448','PGUSER':'hearth_fleet_tests','PGPASSWORD':(pg/'password').read_text().strip(),'PGDATABASE':'postgres'}
psql=['/opt/homebrew/opt/postgresql@16/bin/psql','-X','-qAt','-v','ON_ERROR_STOP=1']
old='hearth_closure_6101aac8cbb0';new=old+'_health'
assert subprocess.check_output(psql+['-c',"SELECT count(*) FROM pg_database WHERE datname='"+new+"'"],env=env,text=True).strip()=='0'
subprocess.run(psql+['-c','CREATE DATABASE '+new+' OWNER '+old],env=env,check=True)
tables=json.loads(Path('/private/tmp/hearth-health-fixture-seed-tables.json').read_text())
tables.append('ssh_certificates')
dump=['/opt/homebrew/opt/postgresql@16/bin/pg_dump','--data-only','--no-owner','--no-acl','--dbname='+old]
for table in tables:dump+=['--table='+table]
data=subprocess.check_output(dump,env=env)
private=Path('/Users/cno/Library/Application Support/Hearth/qualification/01a16eaa')
p=private/'health-realm-seed.sql';p.write_bytes(data);p.chmod(0o600)
lab=['limactl','shell','hearth','--'];venv={**os.environ,'LIMA_HOME':'/Volumes/HearthVM/lima'}
prepare=r'''from pathlib import Path
import sys
root=Path('/var/lib/hearth-closure-6101aac8cbb0');p=root/'control.toml';raw=p.read_text();backup=root/'control-before-health-pin.toml';assert not backup.exists();backup.write_text(raw);backup.chmod(0o600)
old='dbname=hearth_closure_6101aac8cbb0 ';assert old in raw;raw=raw.replace(old,'dbname=hearth_closure_6101aac8cbb0_health ')
new=root/'control-health-prepared.toml';assert not new.exists();new.write_text(raw);new.chmod(0o600)
'''
subprocess.run(lab+['sudo','python3','-c',prepare],env=venv,check=True)
subprocess.run(lab+['sudo','/var/lib/hearth-abx01a16/closure-bin/hearth-control','--config','/var/lib/hearth-closure-6101aac8cbb0/control-health-prepared.toml','migrate'],env=venv,check=True)
env['PGDATABASE']=new
subprocess.run(psql,env=env,input=('SET ROLE '+old+';\nBEGIN;\n').encode()+data+b'\nCOMMIT;\n',stdout=subprocess.DEVNULL,check=True)
subprocess.run(psql+['-c',"UPDATE sessions SET expires_at='2026-10-25 14:00:00+00' WHERE user_id='b33cf7ca-39d8-4529-b5fd-f52674f9660b' AND kind='cli'"],env=env,check=True)
result=dict(database=new,source_database=old,seed_tables=tables,seed_sha256=hashlib.sha256(data).hexdigest(),old_histories_retained=True,threads=0,fleets=0,role_unchanged=True,state_keys_unchanged=True,session_expires='2026-10-25 14:00:00+00')
counts=subprocess.check_output(psql+['-c','SELECT (SELECT count(*) FROM threads),(SELECT count(*) FROM fleet_runs),(SELECT count(*) FROM machine_tasks)'],env=env,text=True).strip();assert counts=='0|0|0',counts
(private/'health-realm.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True)
