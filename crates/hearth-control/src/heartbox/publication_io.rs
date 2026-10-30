//! Person-bound canonical execution and fixed, receipt-bound proposal staging.
use super::publication_types::Publication;
use crate::Result;
use crate::sshexec::Output;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct PublicationExecution {
    pub user: Uuid,
    pub team: String,
    pub machine: Uuid,
    pub operation: Uuid,
    pub login: String,
    pub expected_uid: u32,
    pub repository: String,
    pub script: String,
    pub input: Vec<u8>,
    pub timeout: Duration,
}
#[async_trait::async_trait]
pub trait PublicationHost: Send + Sync {
    async fn execute(
        &self,
        request: PublicationExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output>;
}
pub fn staging_script(publication: &Publication, reverse: bool) -> String {
    format!(
        "python3 -I -c {} {} {} {} {}",
        crate::sshexec::quote(STAGE),
        crate::sshexec::quote(&publication.project.repository),
        crate::sshexec::quote(&publication.project.artifact_root),
        publication.id,
        if reverse { "reverse" } else { "review" }
    )
}
pub fn incoming_path(publication: &Publication) -> String {
    format!(
        "{}/incoming-{}.bundle",
        publication.project.artifact_root.trim_end_matches('/'),
        publication.id
    )
}

pub const STAGE: &str = r#"
import base64, hashlib, json, os, pathlib, stat, subprocess, sys, tempfile
repo=pathlib.Path(sys.argv[1]); artifacts=pathlib.Path(sys.argv[2]); operation=sys.argv[3]; mode=sys.argv[4]
data=sys.stdin.buffer.read(2*1024*1024+1)
if len(data)>2*1024*1024: raise SystemExit('proposal input exceeds 2 MiB')
request=json.loads(data)
if repo.resolve()!=repo or not repo.is_dir(): raise SystemExit('canonical repository identity changed')
for part in [*reversed(artifacts.parents),artifacts]:
    if not part.exists(): part.mkdir(mode=0o700)
    metadata=part.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or stat.S_ISLNK(metadata.st_mode):
        raise SystemExit('artifact parents must be real directories')
if artifacts.stat().st_uid!=os.getuid(): raise SystemExit('artifact directory owner differs from admitted person')
env={k:v for k,v in os.environ.items() if not k.startswith('GIT_')}
env.update(GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_SYSTEM='/dev/null',GIT_CONFIG_GLOBAL='/dev/null',GIT_TERMINAL_PROMPT='0',GIT_LITERAL_PATHSPECS='1',GIT_NO_LAZY_FETCH='1',GIT_AUTHOR_NAME='Hearth',GIT_AUTHOR_EMAIL='heartbox@hearth.invalid',GIT_COMMITTER_NAME='Hearth',GIT_COMMITTER_EMAIL='heartbox@hearth.invalid')
fixed=['git','--no-replace-objects','-c','core.hooksPath=/dev/null','-c','core.fsmonitor=false','-c','core.attributesFile=/dev/null']
def run(args,content=None):
    p=subprocess.run(args,input=content,stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=env)
    if p.returncode: raise SystemExit('proposal staging Git command failed')
    return p.stdout
if run(fixed+['-C',str(repo),'rev-parse','--show-toplevel']).decode().strip()!=str(repo):
    raise SystemExit('canonical target must be repository root')
common=pathlib.Path(run(fixed+['-C',str(repo),'rev-parse','--path-format=absolute','--git-common-dir']).decode().strip())
objects=common/'objects'
if '\n' in str(objects) or '\r' in str(objects): raise SystemExit('invalid object directory')
form=run(fixed+['-C',str(repo),'rev-parse','--show-object-format']).decode().strip()
if form not in ('sha1','sha256'): raise SystemExit('unsupported object format')
destination=artifacts/('incoming-'+operation+'.bundle')
with tempfile.TemporaryDirectory(prefix='hearth-selected-inspect-',dir=artifacts) as temp:
    meta=pathlib.Path(temp)/'metadata.git'
    run(fixed+['init','--bare','--quiet','--template=','--object-format='+form,str(meta)])
    (meta/'objects/info/alternates').write_text(str(objects)+'\n')
    git=fixed+['--git-dir='+str(meta)]
    def g(args,content=None): return run(git+args,content)
    if mode=='review':
        base=request['base']; head=request['head']; files=request['files']
        bundle=base64.b64decode(request['bundle_base64'],validate=True)
        source=pathlib.Path(temp)/'review.bundle'; source.write_bytes(bundle)
        g(['bundle','verify',str(source)])
        g(['fetch','--no-tags','--no-write-fetch-head','--no-recurse-submodules',str(source),head])
        g(['merge-base','--is-ancestor',base,head])
        selected=set()
        def check_image(commit,path,expected):
            row=g(['ls-tree','-z',commit,'--',path])
            if not row:
                if expected is not None: raise SystemExit('review image missing from Git proposal')
                return
            header,name=row.rstrip(b'\0').split(b'\t',1)
            file_mode,kind,object_id=header.decode().split(' ')
            if expected is None or name.decode()!=path or kind!='blob' or int(file_mode,8)!=expected['mode']:
                raise SystemExit('review mode/type/absence differs from Git proposal')
            if int(g(['cat-file','-s',object_id]))!=expected['bytes']: raise SystemExit('review size differs from Git proposal')
            content=g(['cat-file','blob',object_id])
            if hashlib.sha256(content).hexdigest()!=expected['sha256'] or content!=base64.b64decode(expected['content_base64'],validate=True):
                raise SystemExit('review bytes differ from Git proposal')
        for file in files:
            selected.add(file['path'])
            check_image(base,file['path'],file['before'])
            check_image(head,file['path'],file['after'])
        changed={p.decode() for p in g(['diff','--name-only','-z','--no-renames',base,head,'--']).split(b'\0') if p}
        if not changed or not changed.issubset(selected): raise SystemExit('proposal changes outside selected review')
    elif mode=='reverse':
        base=request['commit']; parent=request['parent']
        if g(['rev-parse',base+'^1']).decode().strip()!=parent: raise SystemExit('original publication parent differs from retained proof')
        tree=g(['rev-parse',parent+'^{tree}']).decode().strip()
        head=g(['commit-tree',tree,'-p',base,'-m','Undo Heartbox publication '+request['reverse_of']]).decode().strip()
        g(['update-ref','refs/heads/hearth-reverse',head])
        source=pathlib.Path(temp)/'reverse.bundle'
        g(['bundle','create','--quiet',str(source),'refs/heads/hearth-reverse','^'+base])
        bundle=source.read_bytes()
    else: raise SystemExit('unknown proposal staging mode')
    if not bundle or len(bundle)>2*1024*1024: raise SystemExit('proposal bundle exceeds bound')
    try:
        descriptor=os.open(destination,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600)
    except FileExistsError:
        metadata=destination.lstat()
        if not stat.S_ISREG(metadata.st_mode) or destination.read_bytes()!=bundle:
            raise SystemExit('publication ID already has different incoming bundle bytes')
    else:
        with os.fdopen(descriptor,'wb') as f: f.write(bundle); f.flush(); os.fsync(f.fileno())
    directory=os.open(artifacts,os.O_RDONLY)
    try: os.fsync(directory)
    finally: os.close(directory)
    print(json.dumps({'base':base,'head':head,'sha256':hashlib.sha256(bundle).hexdigest(),'bytes':len(bundle)}))
"#;

#[async_trait::async_trait]
impl<R: crate::hostrpc::HostRpc + 'static, P: crate::auth::IdentityProvider + 'static>
    PublicationHost for crate::http::App<R, P>
{
    async fn execute(
        &self,
        request: PublicationExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        self.threads.execute_canonical(request, cancel).await
    }
}
