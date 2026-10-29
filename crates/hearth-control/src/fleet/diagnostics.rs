//! Person-bound durable decision metadata for stopped disposable workers.
use super::integration::IntegrationExecutor;
use super::retention::RetainedDiagnostic;
use crate::{Error, Result};
use serde::Serialize;
use uuid::Uuid;

/// Only the authorized executor can supply a durable metadata receipt.
///
/// ```compile_fail
/// use hearth_control::fleet::diagnostics::DiagnosticReceipt;
/// let _: DiagnosticReceipt = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReceipt {
    operation_id: Uuid,
    attempt_id: Uuid,
    epoch: i64,
    sha256: String,
    path: String,
    bytes: u64,
}
impl DiagnosticReceipt {
    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }
    pub fn attempt_id(&self) -> Uuid {
        self.attempt_id
    }
    pub fn epoch(&self) -> i64 {
        self.epoch
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}
const MAX_MANIFEST: usize = 65_536;
const CHUNK_BYTES: usize = 16_384;
const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Preserve the owner's retention decision and journal/error metadata. This
/// receipt makes no claim that uncollected files from the worker were archived.
/// The caller must already have observed stop and authorized their discard.
pub async fn persist_diagnostics<E: IntegrationExecutor>(
    executor: &E,
    artifact_root: &str,
    record: &RetainedDiagnostic,
) -> Result<DiagnosticReceipt> {
    use sha2::{Digest, Sha256};
    let invalid =
        || Error::Conflict("diagnostic manifest does not bind its retention decision".into());
    if !artifact_root.starts_with('/')
        || artifact_root == "/"
        || artifact_root.len() > 4096
        || artifact_root.contains(['\0', '\n', '\r'])
        || artifact_root[1..]
            .split('/')
            .any(|p| p.is_empty() || matches!(p, "." | ".."))
        || record.epoch <= 0
        || record.resource_id.is_empty()
        || record.resource_id.len() > 256
        || record.manifest["attempt_id"].as_str() != Some(record.attempt_id.to_string().as_str())
        || record.manifest["operation_id"].as_str()
            != Some(record.operation_id.to_string().as_str())
        || record.manifest["epoch"].as_i64() != Some(record.epoch)
        || record.manifest["resource_id"].as_str() != Some(record.resource_id.as_str())
        || record.manifest["authorized_by"].as_str()
            != Some(record.authorized_by.to_string().as_str())
        || record.manifest["retain_hours"].as_i64() != Some(i64::from(record.retain_hours))
        || record.manifest["delete_after"].as_str() != Some(record.delete_after.as_str())
        || record.manifest["discard_uncollected"].as_bool() != Some(true)
    {
        return Err(invalid());
    }
    let body = serde_json::to_vec(&record.manifest)?;
    if body.len() > MAX_MANIFEST {
        return Err(Error::Invalid("diagnostic manifest exceeds 64 KiB".into()));
    }
    let sha256 = format!("{:x}", Sha256::digest(&body));
    let attempt_dir = format!("{}-{}", record.attempt_id, record.epoch);
    let filename = format!("retention-{}.json", record.operation_id);
    let receipt = DiagnosticReceipt {
        operation_id: record.operation_id,
        attempt_id: record.attempt_id,
        epoch: record.epoch,
        sha256,
        path: format!("{artifact_root}/{attempt_dir}/{filename}"),
        bytes: body.len() as u64,
    };
    if record
        .receipt
        .as_ref()
        .is_some_and(|old| serde_json::to_value(&receipt).ok().as_ref() != Some(old))
    {
        return Err(invalid());
    }
    // Hex chunks keep every authorized script below the home executor's 64 KiB
    // command bound even for a maximally sized manifest with shell metacharacters.
    // Parts are immutable; only a complete matching digest can be published.
    for (index, chunk) in body.chunks(CHUNK_BYTES).enumerate() {
        let encoded: String = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
        let script = script(
            artifact_root,
            &attempt_dir,
            &filename,
            &receipt,
            index as i32,
            &encoded,
        );
        let out = execute(executor, &script).await?;
        if !matches!(out.as_str(), "staged" | "exists") {
            return Err(Error::Host(
                "invalid diagnostic staging acknowledgement".into(),
            ));
        }
    }
    let out = execute(
        executor,
        &script(artifact_root, &attempt_dir, &filename, &receipt, -1, ""),
    )
    .await?;
    if out != format!("{} {}", receipt.sha256, receipt.bytes) {
        return Err(Error::Host(
            "invalid durable diagnostic integrity acknowledgement".into(),
        ));
    }
    Ok(receipt)
}
async fn execute<E: IntegrationExecutor>(executor: &E, script: &str) -> Result<String> {
    let output = executor.execute(script, IO_TIMEOUT).await?;
    if output.status != Some(0) || output.stdout.len() > 1024 || output.stderr.len() > 1_048_576 {
        return Err(Error::Conflict(
            "diagnostic metadata persistence failed; inspect retained effects before retrying"
                .into(),
        ));
    }
    String::from_utf8(output.stdout)
        .map(|s| s.trim().to_owned())
        .map_err(|_| Error::Host("invalid diagnostic persistence reply".into()))
}
fn script(
    root: &str,
    dir: &str,
    name: &str,
    receipt: &DiagnosticReceipt,
    index: i32,
    chunk: &str,
) -> String {
    let args = serde_json::json!({"root":root,"dir":dir,"name":name,"sha256":receipt.sha256,"bytes":receipt.bytes,"index":index,"chunk":chunk});
    format!(
        "set -euo pipefail\numask 077\npython3 -I - '{}' <<'HEARTH_DIAGNOSTIC_METADATA'\n{}\nHEARTH_DIAGNOSTIC_METADATA\n",
        args.to_string().replace('\'', "'\\''"),
        WRITE
    )
}

// No worker IO occurs here. The only production process is supplied by the
// initiating person's existing admitted canonical-machine executor.
const WRITE: &str = r#"
import hashlib, json, os, stat, sys, uuid
p=json.loads(sys.argv[1])
def require(ok):
    if not ok: raise ValueError('diagnostic metadata validation failed')
parts=p['root'][1:].split('/')+[p['dir']]
directory=os.open('/',os.O_RDONLY|os.O_DIRECTORY)
try:
    for index,part in enumerate(parts):
        require(part not in ('','.','..') and '/' not in part)
        try:
            child=os.open(part,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=directory)
        except FileNotFoundError:
            try:
                os.mkdir(part,0o700,dir_fd=directory)
                os.fsync(directory)
            except FileExistsError: pass
            child=os.open(part,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=directory)
        os.close(directory)
        directory=child
        if index>=len(parts)-2:
            info=os.fstat(directory)
            require(info.st_uid==os.geteuid() and stat.S_IMODE(info.st_mode)&0o077==0)
    def read(name,bound):
        fd=os.open(name,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=directory)
        with os.fdopen(fd,'rb') as source:
            info=os.fstat(source.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_uid==os.geteuid())
            require(stat.S_IMODE(info.st_mode)==0o600)
            body=source.read(bound+1)
            require(len(body)<=bound)
            os.fsync(source.fileno())
            return body
    def atomic(name,body):
        temporary='.retention-tmp-'+uuid.uuid4().hex
        fd=os.open(temporary,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600,dir_fd=directory)
        try:
            with os.fdopen(fd,'wb') as target:
                target.write(body)
                target.flush()
                os.fsync(target.fileno())
            try:
                os.link(temporary,name,src_dir_fd=directory,dst_dir_fd=directory,follow_symlinks=False)
            except FileExistsError:
                require(read(name,len(body))==body)
        finally:
            os.unlink(temporary,dir_fd=directory)
            os.fsync(directory)
        require(read(name,len(body))==body)
    def valid(body):
        require(len(body)==p['bytes'] and hashlib.sha256(body).hexdigest()==p['sha256'])
    try:
        existing=read(p['name'],65536)
    except FileNotFoundError: existing=None
    prefix='.'+p['name']+'-'+p['sha256']+'.part-'
    count=(p['bytes']+16383)//16384
    if existing is not None:
        valid(existing)
        if p['index']<0:
            for index in range(count):
                try: os.unlink(prefix+str(index),dir_fd=directory)
                except FileNotFoundError: pass
        os.fsync(directory)
        print('exists' if p['index']>=0 else p['sha256']+' '+str(len(existing)))
    elif p['index']>=0:
        index=p['index']
        body=bytes.fromhex(p['chunk'])
        require(0<=index<count and len(body)==min(16384,p['bytes']-index*16384))
        atomic(prefix+str(index),body)
        print('staged')
    else:
        try:
            body=b''.join(read(prefix+str(index),16384) for index in range(count))
        except FileNotFoundError:
            # An identical concurrent publisher may already have removed parts.
            body=read(p['name'],65536)
        valid(body)
        atomic(p['name'],body)
        for index in range(count):
            try: os.unlink(prefix+str(index),dir_fd=directory)
            except FileNotFoundError: pass
        os.fsync(directory)
        print(p['sha256']+' '+str(len(body)))
finally:
    os.close(directory)
"#;
