from pathlib import Path
import io,subprocess,tarfile,sys
root=Path('/Users/cno/hearth')
candidate='/home/cno.guest/hearth-provider-20261018'
paths=sys.argv[1:] or ['Cargo.toml','Cargo.lock','crates']
def include(info):
    if any(part in {'target','node_modules','.DS_Store'} for part in Path(info.name).parts): return None
    return info
buffer=io.BytesIO()
with tarfile.open(fileobj=buffer,mode='w:gz') as archive:
    for relative in paths: archive.add(root/relative,arcname=relative,filter=include)
result=subprocess.run(['/opt/homebrew/bin/limactl','shell','fcnest','--','tar','xzmf','-','-C',candidate],input=buffer.getvalue(),capture_output=True)
if result.returncode:
    sys.stderr.buffer.write(result.stderr); raise SystemExit(result.returncode)
print('Synced',len(buffer.getvalue()),'compressed source bytes into isolated provider candidate')
