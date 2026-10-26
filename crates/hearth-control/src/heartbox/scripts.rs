//! Fixed guest operations for standalone, person-owned workspaces.

use crate::{Error, Result};
use serde_json::Value;

pub const WORKSPACE: &str = ".heartbox/workspace";
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_ARCHIVE_BYTES: usize = 2 * 1024 * 1024;

/// One process-group frame, checked against the existing native transport bound.
pub fn frame(argv: &[String], cwd: &str) -> Result<Vec<String>> {
    let command = argv
        .iter()
        .map(|arg| crate::sshexec::quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let grouped = crate::sshexec::group_script(cwd, &format!("exec {command}"));
    let framed = vec![
        "bash".to_owned(),
        "--noprofile".to_owned(),
        "--norc".to_owned(),
        "-c".to_owned(),
        grouped,
    ];
    if framed.iter().map(String::len).sum::<usize>() > 65536 {
        return Err(Error::Invalid(
            "command exceeds the native transport bound after process-group framing".into(),
        ));
    }
    Ok(framed)
}

pub fn arguments(kind: &str, payload: &Value, workspace: &str) -> Result<(Vec<String>, Vec<u8>)> {
    let python = |source: &str, extra: Vec<String>| {
        let mut argv = vec![
            "python3".into(),
            "-I".into(),
            "-c".into(),
            source.into(),
            workspace.into(),
        ];
        argv.extend(extra);
        argv
    };
    match kind {
        "exec" => {
            let argv = payload["argv"]
                .as_array()
                .ok_or_else(|| Error::Invalid("argv must be an array".into()))?;
            if argv.is_empty() || argv.len() > 128 {
                return Err(Error::Invalid("argv requires 1..128 arguments".into()));
            }
            let mut command = Vec::new();
            let mut bytes = 0;
            for arg in argv {
                let arg = arg
                    .as_str()
                    .ok_or_else(|| Error::Invalid("argv must contain strings".into()))?;
                if arg.contains('\0') {
                    return Err(Error::Invalid("argv contains NUL".into()));
                }
                bytes += arg.len();
                command.push(arg.to_owned());
            }
            if bytes > 65536 || command[0].is_empty() {
                return Err(Error::Invalid(
                    "command exceeds the bounded argv size".into(),
                ));
            }
            Ok((command, Vec::new()))
        }
        "read" | "write" => {
            let path = payload["path"]
                .as_str()
                .ok_or_else(|| Error::Invalid("path is required".into()))?;
            validate_path(path)?;
            let input = if kind == "write" {
                use base64::Engine;
                let text = payload["content_base64"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("content_base64 is required".into()))?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .map_err(|_| Error::Invalid("invalid file base64".into()))?;
                if bytes.len() > MAX_FILE_BYTES {
                    return Err(Error::Invalid("file exceeds 1 MiB".into()));
                }
                bytes
            } else {
                Vec::new()
            };
            Ok((python(FILE, vec![kind.into(), path.into()]), input))
        }
        "diff" => {
            let script = format!(
                "{}\nWD={}\n{}\ng read-tree HEAD\ng diff --no-ext-diff --no-textconv --ignore-submodules=all --binary HEAD --\ng ls-files --others --exclude-standard\n",
                crate::fleet::worker::workspace_environment(),
                crate::sshexec::quote(workspace),
                crate::fleet::worker::workspace_view()
            );
            Ok((
                vec![
                    "bash".into(),
                    "--noprofile".into(),
                    "--norc".into(),
                    "-c".into(),
                    script,
                ],
                Vec::new(),
            ))
        }
        "review" => {
            let base = payload["base"]
                .as_str()
                .ok_or_else(|| Error::Invalid("review needs admitted seed".into()))?;
            let paths: Vec<String> = serde_json::from_value(payload["paths"].clone())?;
            super::review_capture::arguments(workspace, base, &paths)
        }
        "collect" => Ok((python(COLLECT, Vec::new()), Vec::new())),
        _ => Err(Error::Invalid("unsupported standalone operation".into())),
    }
}

pub fn validate_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with('/')
        || path.contains('\0')
        || path.split('/').any(|part| matches!(part, ".." | ".git"))
    {
        return Err(Error::Invalid(
            "file path must stay within the Heartbox workspace and outside .git".into(),
        ));
    }
    Ok(())
}

pub const INITIALIZE: &str = r#"
import hashlib, json, os, pathlib, stat, subprocess, sys
workspace, seed, digest = sys.argv[1:4]
data = sys.stdin.buffer.read(64*1024*1024+1)
if not data or len(data)>64*1024*1024 or hashlib.sha256(data).hexdigest()!=digest:
    raise SystemExit('seed bundle integrity or size mismatch')
p=pathlib.Path(workspace)
for parent in [*reversed(p.parents),p]:
    if not parent.exists(): parent.mkdir(mode=0o700)
    st=parent.lstat()
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):
        raise SystemExit('workspace parents must be real directories')
if p.stat().st_uid!=os.getuid() or any(p.iterdir()):
    raise SystemExit('workspace must be fresh and owned by the admitted person')
state=p.parent/'seed.bundle'
with state.open('xb') as f:
    f.write(data); f.flush(); os.fsync(f.fileno())
env=dict(os.environ,GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_SYSTEM='/dev/null',GIT_CONFIG_GLOBAL='/dev/null',GIT_TERMINAL_PROMPT='0')
git=['git','--no-replace-objects','-c','core.hooksPath=/dev/null','-c','core.fsmonitor=false','-c','core.attributesFile=/dev/null']
subprocess.run(git+['clone','--no-checkout','--no-hardlinks','--template=',str(state),workspace],env=env,check=True,stdout=sys.stderr)
subprocess.run(git+['-C',workspace,'checkout','--detach',seed],env=env,check=True,stdout=sys.stderr)
actual=subprocess.check_output(git+['-C',workspace,'rev-parse','HEAD'],env=env,text=True).strip()
if actual!=seed: raise SystemExit('checked-out seed differs from admission')
print(json.dumps({'seed_head':actual,'ready':True}))
"#;

const FILE: &str = r#"
import base64, json, os, pathlib, stat, sys
root=pathlib.Path(sys.argv[1]); operation,path=sys.argv[2:4]
if root.resolve()!=root or not root.is_dir(): raise SystemExit('workspace identity changed')
relative=pathlib.PurePosixPath(path)
if relative.is_absolute() or any(p in ('..','.git') for p in relative.parts) or not relative.parts:
    raise SystemExit('path escapes the workspace')
target=root/path
resolved=target.resolve()
if not resolved.is_relative_to(root) or '.git' in resolved.relative_to(root).parts:
    raise SystemExit('path escapes the workspace or aliases protected .git metadata')
limit=1024*1024
if operation=='read':
    if not target.is_file() or target.stat().st_size>limit: raise SystemExit('read requires a regular file <= 1 MiB')
    with target.open('rb') as f: data=f.read(limit+1)
    if len(data)>limit: raise SystemExit('file grew beyond the read bound')
    print(json.dumps({'path':path,'content_base64':base64.b64encode(data).decode(),'bytes':len(data)}))
elif operation=='write':
    data=sys.stdin.buffer.read(limit+1)
    if len(data)>limit: raise SystemExit('write exceeds 1 MiB')
    target.parent.mkdir(parents=True,exist_ok=True)
    if not target.parent.resolve().is_relative_to(root): raise SystemExit('parent escapes the workspace')
    with target.open('wb') as f: f.write(data); f.flush(); os.fsync(f.fileno())
    print(json.dumps({'path':path,'bytes':len(data)}))
else: raise SystemExit('unknown file operation')
"#;

const COLLECT: &str = r#"
import base64, hashlib, io, json, os, pathlib, stat, sys, tarfile
root=pathlib.Path(sys.argv[1])
if root.resolve()!=root or not root.is_dir(): raise SystemExit('workspace identity changed')
manifest=[]; total=0; buffer=io.BytesIO()
with tarfile.open(fileobj=buffer,mode='w:gz',dereference=False) as archive:
    for current,dirs,files in os.walk(root,followlinks=False):
        dirs[:]=sorted(d for d in dirs if d!='.git')
        for name in dirs:
            if (pathlib.Path(current)/name).is_symlink(): raise SystemExit('collection refuses symlink directories')
        for name in sorted(files):
            path=pathlib.Path(current)/name; relative=path.relative_to(root).as_posix()
            if '.git' in pathlib.PurePosixPath(relative).parts: continue
            metadata=path.lstat()
            if not stat.S_ISREG(metadata.st_mode): raise SystemExit('collection requires regular files')
            total+=metadata.st_size
            if total>64*1024*1024 or len(manifest)>=2000: raise SystemExit('workspace exceeds collection bound')
            with path.open('rb') as f: data=f.read(metadata.st_size+1)
            if len(data)!=metadata.st_size: raise SystemExit('file changed during collection')
            item=tarfile.TarInfo(relative); item.size=len(data); item.mode=stat.S_IMODE(metadata.st_mode)
            archive.addfile(item,io.BytesIO(data))
            manifest.append({'path':relative,'bytes':len(data),'sha256':hashlib.sha256(data).hexdigest()})
            if buffer.tell()>2*1024*1024: raise SystemExit('archive exceeds 2 MiB')
data=buffer.getvalue()
if len(data)>2*1024*1024 or len(json.dumps(manifest).encode())>64*1024:
    raise SystemExit('collection archive/manifest exceeds bounded transport')
print(json.dumps({'archive_base64':base64.b64encode(data).decode(),'sha256':hashlib.sha256(data).hexdigest(),'manifest':manifest}))
"#;
