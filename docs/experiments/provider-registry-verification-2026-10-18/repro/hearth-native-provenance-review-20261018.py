from pathlib import Path
import sys

# Keep the original artifact review immutable; adapt it for a new, explicit pin.
source=Path('/tmp/hearth-native-bundle-review-20261018.py').read_text()
bundle_name,manifest_pin,archive_pin=sys.argv[1:]
assert bundle_name=='bundle-source-provenance-v2'
assert all(len(pin)==64 and set(pin)<=set('0123456789abcdef') for pin in [manifest_pin,archive_pin])
source=source.replace("bundle=root/'bundle-manifest-v2'", "bundle=root/"+repr(bundle_name))
source=source.replace("expected='2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea'",'expected='+repr(manifest_pin))
source=source.replace("root/'bundle-manifest-v2.tar.gz'",'root/'+repr(bundle_name+'.tar.gz'))
source=source.replace("archive=='7fe3378d8df5f8dbf10fe2bf62724ec37ae9294ca5a0b13badbffb250403c03a'",'archive=='+repr(archive_pin))
source=source.replace("root/'independent-root-review.json'","root/'independent-source-provenance-review.json'")
assert "bundle=root/'bundle-manifest-v2'" not in source
exec(compile(source,'independent-native-bundle-review','exec'))

# Stream the actual transport archive independently, without another extraction.
import tarfile, hashlib, json
seen=set()
regular_bytes=0
with tarfile.open(root/(bundle_name+'.tar.gz'),'r|gz') as transport:
    for member in transport:
        path=Path(member.name)
        assert not path.is_absolute() and path.parts[0]==bundle_name and '..' not in path.parts
        relative=path.relative_to(bundle_name).as_posix()
        assert relative not in seen, relative
        seen.add(relative)
        assert len(seen)<=60000 and len(path.parts)<=65
        if member.isdir():
            assert (bundle/relative).is_dir() and not (bundle/relative).is_symlink()
            continue
        assert relative=='manifest.json' or relative in actual, relative
        if member.issym():
            assert relative!='manifest.json' and actual[relative]['kind']=='symlink'
            assert member.linkname==actual[relative]['target']
            continue
        assert member.isfile() and not member.islnk() and member.size<=512*1024**2
        assert relative=='manifest.json' or actual[relative]['kind']=='file'
        f=transport.extractfile(member)
        digest=hashlib.sha256()
        for chunk in iter(lambda:f.read(65536),b''):
            digest.update(chunk)
        assert digest.hexdigest()==(expected if relative=='manifest.json' else actual[relative]['sha256']),relative
        regular_bytes+=member.size
        assert regular_bytes<=4*1024**3+8*1024**2
assert set(actual)|{'manifest.json'}<=seen
record.update(archiveContentInventoryVerified=True,archiveEntries=len(seen),archiveRegularBytes=regular_bytes)
(root/'independent-source-provenance-review.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps({'archiveContentInventoryVerified':True,'archiveEntries':len(seen),'archiveRegularBytes':regular_bytes}))
