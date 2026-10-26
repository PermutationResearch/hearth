import re,subprocess,uuid,json
from pathlib import Path
root=Path('/Users/cno/hearth-wt/heartbox-standalone/crates/hearth-control')
psql='/opt/homebrew/Cellar/postgresql@16/16.14/bin/psql'
base='host=/private/tmp/hb-pg-01a1744e port=55479 user=cno'
name='hb_schema_'+uuid.uuid4().hex
paths=re.findall(r'include_str!\("\.\./migrations/([^\"]+)"\)',(root/'src/db.rs').read_text())
sql='\n'.join((root/'migrations'/p).read_text() for p in paths)
Path('/private/tmp/heartbox-phase2-design/store-evidence/schema-input.sql').write_text(sql)
subprocess.run([psql,base+' dbname=postgres','-X','-v','ON_ERROR_STOP=1','-c',f'CREATE DATABASE {name}'],check=True,stdout=subprocess.PIPE)
try:
 run=subprocess.run([psql,base+' dbname='+name,'-X','-v','ON_ERROR_STOP=1','-f','/private/tmp/heartbox-phase2-design/store-evidence/schema-input.sql'],stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
 Path('/private/tmp/heartbox-phase2-design/store-evidence/schema-check.log').write_bytes(run.stdout)
 print(json.dumps({'database':name,'migration_count':len(paths),'exit_code':run.returncode}))
 if run.returncode: print(run.stdout.decode(errors='replace')[-6000:])
 assert run.returncode==0
finally:
 subprocess.run([psql,base+' dbname=postgres','-X','-v','ON_ERROR_STOP=1','-c',f'DROP DATABASE {name} WITH (FORCE)'],check=True,stdout=subprocess.PIPE)
