from pathlib import Path
import subprocess,hashlib,json,tarfile,re,shutil
root=Path('/home/cno.guest/hearth-provider-20261018')
out=root/'ubuntu-bus-prerequisite-1.14.10-4ubuntu4.1'
assert not out.exists(),'preserve existing artifact'
out.mkdir(mode=0o700);packages=out/'packages';packages.mkdir();tree=out/'root';tree.mkdir()
specs=[x+'=1.14.10-4ubuntu4.1' for x in ['dbus','dbus-daemon','dbus-bin','dbus-system-bus-common','dbus-session-bus-common','libdbus-1-3']]
records=[]
for spec in specs:
 r=subprocess.run(['apt-cache','show',spec],check=True,capture_output=True,text=True)
 fields=dict(line.split(': ',1) for line in r.stdout.splitlines() if ': ' in line and not line.startswith(' '))
 records.append({k:fields[k] for k in ['Package','Version','Filename','SHA256']})
r=subprocess.run(['apt-get','download']+specs,cwd=packages,capture_output=True,text=True,timeout=90)
if r.returncode:raise RuntimeError('exact public package download failed: '+r.stderr[-1500:])
for record in records:
 file=packages/Path(record['Filename']).name;assert file.is_file()
 assert hashlib.sha256(file.read_bytes()).hexdigest()==record['SHA256']
 subprocess.run(['dpkg-deb','--extract',str(file),str(tree)],check=True,capture_output=True)
# Additional runtime libraries are copied as measured public OS files. The
# receiver keeps existing guest libraries; only absent sonames are provisioned.
libs=out/'runtime-libraries';libs.mkdir()
ldd=subprocess.run(['ldd','/usr/bin/dbus-daemon'],check=True,capture_output=True,text=True).stdout
library_records=[]
for line in ldd.splitlines():
 match=re.search(r'^\s*(\S+) => (/\S+) ',line)
 if not match:continue
 soname,path=match.groups();source=Path(path).resolve()
 if soname=='libc.so.6':continue
 target=libs/soname;shutil.copyfile(source,target)
 library_records.append({'soname':soname,'source':str(source),'sha256':hashlib.sha256(target.read_bytes()).hexdigest()})
manifest={'qualification_only':True,'packages':records,'runtime_libraries':library_records,'source_os':Path('/etc/os-release').read_text()}
(out/'manifest.json').write_text(json.dumps(manifest,indent=2))
with tarfile.open(out/'prerequisite-root.tar','w') as t:t.add(tree,arcname='.',recursive=True)
print('Prepared explicit offline Ubuntu bus prerequisite',out)
print('package_count',len(records),'library_count',len(library_records),'manifest_sha256',hashlib.sha256((out/'manifest.json').read_bytes()).hexdigest(),flush=True)
