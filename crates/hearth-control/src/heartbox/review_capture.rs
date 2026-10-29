//! Fixed selected-file capture using private Git metadata and literal paths.
use super::review_types::{self, FileChange, ReviewPackage};
use super::{Command, Session};
use crate::{Error, Result};
use serde::Deserialize;

pub fn arguments(workspace: &str, base: &str, paths: &[String]) -> Result<(Vec<String>, Vec<u8>)> {
    if !review_types::oid(base) || !workspace.starts_with('/') {
        return Err(Error::Invalid(
            "review requires an admitted workspace and seed".into(),
        ));
    }
    let paths = review_types::normalize_paths(paths.to_vec())?;
    Ok((
        vec![
            "python3".into(),
            "-I".into(),
            "-c".into(),
            SCRIPT.into(),
            workspace.into(),
            base.into(),
        ],
        serde_json::to_vec(&paths)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    base: String,
    head: String,
    files: Vec<FileChange>,
    bundle_base64: String,
}
pub fn from_capture(session: &Session, command: &Command, output: &[u8]) -> Result<ReviewPackage> {
    if output.len() > review_types::MAX_PACKAGE_BYTES {
        return Err(Error::Invalid("selected review exceeds 2 MiB".into()));
    }
    let capture: Capture = serde_json::from_slice(output)
        .map_err(|_| Error::Host("selected review returned invalid capture evidence".into()))?;
    let requested: Vec<String> = serde_json::from_value(command.payload["paths"].clone())?;
    let paths = review_types::normalize_paths(requested)?;
    if capture.base != session.seed_head
        || capture.files.iter().map(|f| &f.path).ne(paths.iter())
        || command.session_id != session.id
        || command.generation != session.generation
        || command.kind != super::CommandKind::Review
    {
        return Err(Error::Host(
            "selected review differs from its admitted selection or seed".into(),
        ));
    }
    let package = ReviewPackage {
        format: review_types::FORMAT.into(),
        session_id: session.id,
        review_id: command.id,
        generation: session.generation,
        base: capture.base,
        head: capture.head,
        files: capture.files,
        bundle_base64: capture.bundle_base64,
    };
    package.validate()?;
    Ok(package)
}

pub const SCRIPT: &str = r#"
import base64, hashlib, json, os, pathlib, stat, subprocess, sys, tempfile
root=pathlib.Path(sys.argv[1]); base=sys.argv[2]
paths=json.loads(sys.stdin.buffer.read(300000))
if root.resolve()!=root or not root.is_dir(): raise SystemExit('workspace identity changed')
if not isinstance(paths,list) or not 1<=len(paths)<=64 or paths!=sorted(set(paths)):
    raise SystemExit('review requires unique sorted exact files')
for name in paths:
    if not isinstance(name,str) or not name or len(name.encode())>4096 or name.startswith('/') or any(ord(c)<32 or ord(c)==127 for c in name) or any(c in name for c in '*?[]') or any(p in ('','.','..','.git') for p in name.split('/')):
        raise SystemExit('invalid selected review path')
env={k:v for k,v in os.environ.items() if not k.startswith('GIT_')}
env.update(GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_SYSTEM='/dev/null',GIT_CONFIG_GLOBAL='/dev/null',GIT_TERMINAL_PROMPT='0',GIT_LITERAL_PATHSPECS='1',GIT_NO_LAZY_FETCH='1',GIT_AUTHOR_NAME='Hearth',GIT_AUTHOR_EMAIL='heartbox@hearth.invalid',GIT_COMMITTER_NAME='Hearth',GIT_COMMITTER_EMAIL='heartbox@hearth.invalid')
fixed=['git','--no-replace-objects','-c','core.hooksPath=/dev/null','-c','core.fsmonitor=false','-c','core.attributesFile=/dev/null']
def run(args,data=None):
    p=subprocess.run(args,input=data,stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=env)
    if p.returncode: raise SystemExit('selected review Git command failed: '+p.stderr.decode(errors='replace')[-1000:])
    return p.stdout
def image(data,mode):
    if len(data)>1024*1024: raise SystemExit('selected file exceeds 1 MiB')
    return {'sha256':hashlib.sha256(data).hexdigest(),'bytes':len(data),'mode':mode,'content_base64':base64.b64encode(data).decode()}
common=pathlib.Path(run(fixed+['-C',str(root),'rev-parse','--path-format=absolute','--git-common-dir']).decode().strip())
objects=common/'objects'
if '\n' in str(objects) or '\r' in str(objects): raise SystemExit('invalid Git object directory')
form=run(fixed+['-C',str(root),'rev-parse','--show-object-format']).decode().strip()
if form not in ('sha1','sha256'): raise SystemExit('unsupported Git object format')
with tempfile.TemporaryDirectory(prefix='hearth-selected-review-') as temp:
    meta=pathlib.Path(temp)/'metadata.git'
    run(fixed+['init','--bare','--quiet','--template=','--object-format='+form,str(meta)])
    (meta/'objects/info/alternates').write_text(str(objects)+'\n')
    git=fixed+['--git-dir='+str(meta)]
    def g(args,data=None): return run(git+args,data)
    g(['cat-file','-e',base+'^{commit}'])
    g(['read-tree',base])
    files=[]; captured_json_bytes=2
    for name in paths:
        row=g(['ls-tree','-z',base,'--',name])
        before=None
        if row:
            header,path=row.rstrip(b'\0').split(b'\t',1)
            mode,kind,object_id=header.decode().split(' ')
            if path.decode()!=name or kind!='blob' or mode not in ('100644','100755'):
                raise SystemExit('review only supports exact regular files, not directories/symlinks/submodules')
            if int(g(['cat-file','-s',object_id]))>1024*1024: raise SystemExit('selected seed file exceeds 1 MiB')
            before=image(g(['cat-file','blob',object_id]),int(mode,8))
        target=root/name
        for parent in target.parents:
            if parent==root: break
            if parent.is_symlink(): raise SystemExit('selected file aliases a symlink directory')
        if not target.resolve().is_relative_to(root) or '.git' in target.resolve().relative_to(root).parts:
            raise SystemExit('selected file escapes workspace or aliases Git metadata')
        after=None
        if target.exists() or target.is_symlink():
            metadata=target.lstat()
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_size>1024*1024:
                raise SystemExit('selected workspace file must be a regular file <=1 MiB')
            fd=os.open(target,os.O_RDONLY|os.O_NOFOLLOW)
            with os.fdopen(fd,'rb') as f:
                metadata=os.fstat(f.fileno()); data=f.read(1024*1024+1)
                if not stat.S_ISREG(metadata.st_mode) or len(data)!=metadata.st_size:
                    raise SystemExit('selected file changed during capture')
            mode=0o100755 if metadata.st_mode&0o111 else 0o100644
            after=image(data,mode)
            blob=g(['hash-object','-w','--stdin'],data).decode().strip()
            g(['update-index','--add','--cacheinfo',format(mode,'o'),blob,name])
        else:
            g(['update-index','-z','--index-info'],b'0 '+b'0'*len(base)+b'\t'+name.encode()+b'\0')
        if before is None and after is None: raise SystemExit('selected path absent from seed and workspace')
        entry={'path':name,'before':before,'after':after}
        captured_json_bytes+=len(json.dumps(entry,separators=(',',':')).encode())+1
        if captured_json_bytes>2*1024*1024-1024: raise SystemExit('selected review exceeds 2 MiB package bound')
        files.append(entry)
    tree=g(['write-tree']).decode().strip()
    head=g(['commit-tree',tree,'-p',base,'-m','Heartbox selected-file review']).decode().strip()
    g(['update-ref','refs/heads/hearth-review',head])
    bundle=pathlib.Path(temp)/'review.bundle'
    g(['bundle','create','--quiet',str(bundle),'refs/heads/hearth-review','^'+base])
    if bundle.stat().st_size>2*1024*1024: raise SystemExit('selected review bundle exceeds package bound')
    result={'base':base,'head':head,'files':files,'bundle_base64':base64.b64encode(bundle.read_bytes()).decode()}
    encoded=json.dumps(result,separators=(',',':')).encode()
    if len(encoded)>2*1024*1024-1024: raise SystemExit('selected review exceeds 2 MiB package bound')
    sys.stdout.buffer.write(encoded)
"#;
