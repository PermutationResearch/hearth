//! Durable local before-images; retries and undo refuse changed destinations.
use crate::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub session_id: String,
    pub review_id: String,
    pub path: Option<String>,
    pub side: Option<String>,
    pub output: PathBuf,
    pub replace: bool,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Image {
    content_base64: String,
    mode: u32,
}
impl Image {
    fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = STANDARD
            .decode(&self.content_base64)
            .map_err(|e| format!("export journal base64: {e}"))?;
        if bytes.len() > MAX_BYTES {
            return Err("export journal image exceeds 2 MiB".into());
        }
        Ok(bytes)
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    request: Request,
    before: Option<Image>,
    after: Image,
    state: State,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Prepared,
    Exported,
    Undoing,
    Undone,
}

struct Journal {
    root: PathBuf,
    _lock: File,
}
impl Journal {
    fn open() -> Result<Self> {
        let home = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(
                std::env::var_os("HOME")
                    .ok_or("HOME or XDG_STATE_HOME is required for export receipts")?,
            )
            .join(".local/state"),
        };
        if !home.is_absolute() {
            return Err("XDG_STATE_HOME must be absolute".into());
        }
        let root = home.join("hearth/heartbox-exports");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .map_err(|e| format!("create export journal: {e}"))?;
        let meta = fs::symlink_metadata(&root).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err("export journal must be a private nonsymlink directory (0700)".into());
        }
        let root = fs::canonicalize(root).map_err(|e| format!("resolve export journal: {e}"))?;
        if root.ancestors().any(|p| p.join(".git").exists()) {
            return Err("export journal must be outside a Git checkout; set XDG_STATE_HOME".into());
        }
        let lock_path = root.join(".lock");
        if fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file()) {
            return Err("export journal lock must be a regular file".into());
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| format!("open export journal lock: {e}"))?;
        lock.try_lock()
            .map_err(|e| format!("export journal is busy: {e}"))?;
        Ok(Self { root, _lock: lock })
    }
    fn path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }
    fn load(&self, id: &str) -> Result<Option<Record>> {
        let path = self.path(id);
        let Some(image) = read_image(&path, 6 * 1024 * 1024)? else {
            return Ok(None);
        };
        let bytes = STANDARD
            .decode(image.content_base64)
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("export receipt {}: {e}", path.display()))
    }
    fn save(&self, record: &Record) -> Result<()> {
        let bytes =
            serde_json::to_vec(record).map_err(|e| format!("encode export receipt: {e}"))?;
        atomic_write(&self.path(&record.request.id), &bytes, 0o600, true)
    }
    fn result(&self, record: &Record) -> Result<Value> {
        let bytes = record.after.bytes()?;
        Ok(
            json!({"id":record.request.id,"state":record.state,"output":record.request.output,
            "session_id":record.request.session_id,"review_id":record.request.review_id,
            "path":record.request.path,"side":record.request.side,"bytes":bytes.len(),
            "sha256":format!("{:x}",Sha256::digest(&bytes)),"receipt":self.path(&record.request.id)}),
        )
    }
    fn apply(&self, mut record: Record) -> Result<Value> {
        if record.state == State::Undone {
            return self.result(&record);
        }
        if record.state == State::Undoing {
            return Err("export is being undone; use undo-export with its saved ID".into());
        }
        let current = read_image(&record.request.output, MAX_BYTES)?;
        if current.as_ref() == Some(&record.after) {
            record.state = State::Exported;
            self.save(&record)?;
            return self.result(&record);
        }
        if current != record.before {
            return Err(format!(
                "export destination changed; preserved {} (receipt {})",
                record.request.output.display(),
                self.path(&record.request.id).display()
            ));
        }
        if record.state == State::Exported {
            return Err(
                "export destination no longer matches its postimage; it was preserved".into(),
            );
        }
        atomic_write(
            &record.request.output,
            &record.after.bytes()?,
            record.after.mode,
            record.before.is_some(),
        )?;
        record.state = State::Exported;
        self.save(&record)?;
        self.result(&record)
    }
}

pub fn normalize_output(path: &Path) -> Result<PathBuf> {
    let filename = path.file_name().ok_or("output must name a file")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)
        .map_err(|e| format!("resolve output parent: {e}"))?
        .join(filename))
}

pub fn resume(request: &Request) -> Result<Option<Value>> {
    let journal = Journal::open()?;
    let Some(record) = journal.load(&request.id)? else {
        return Ok(None);
    };
    if &record.request != request {
        return Err("export ID already belongs to different arguments".into());
    }
    journal.apply(record).map(Some)
}

pub fn preflight(request: &Request) -> Result<()> {
    let journal = Journal::open()?;
    if request.output.starts_with(&journal.root) {
        return Err("output must be outside the export journal".into());
    }
    if read_image(&request.output, MAX_BYTES)?.is_some() && !request.replace {
        return Err("output exists; use --replace to save a before-image explicitly".into());
    }
    Ok(())
}

pub fn commit(request: Request, bytes: Vec<u8>, mode: u32) -> Result<Value> {
    if bytes.len() > MAX_BYTES {
        return Err("export exceeds 2 MiB".into());
    }
    let journal = Journal::open()?;
    if let Some(record) = journal.load(&request.id)? {
        if record.request != request {
            return Err("export ID already belongs to different arguments".into());
        }
        return journal.apply(record);
    }
    let before = read_image(&request.output, MAX_BYTES)?;
    if before.is_some() && !request.replace {
        return Err("output exists; use --replace to save a before-image explicitly".into());
    }
    if request.output.starts_with(&journal.root) {
        return Err("output must be outside the export journal".into());
    }
    let record = Record {
        request,
        before,
        after: Image {
            content_base64: STANDARD.encode(bytes),
            mode,
        },
        state: State::Prepared,
    };
    journal.save(&record)?;
    journal.apply(record)
}

pub fn undo(id: &str) -> Result<Value> {
    let journal = Journal::open()?;
    let mut record = journal.load(id)?.ok_or("export ID has no local receipt")?;
    if record.state == State::Undone {
        return journal.result(&record);
    }
    let current = read_image(&record.request.output, MAX_BYTES)?;
    if record.state == State::Undoing && current == record.before {
        record.state = State::Undone;
        journal.save(&record)?;
        return journal.result(&record);
    }
    if current.as_ref() != Some(&record.after) {
        return Err(format!(
            "undo-export refused: {} differs from the exported postimage; later edits were preserved",
            record.request.output.display()
        ));
    }
    record.state = State::Undoing;
    journal.save(&record)?;
    match &record.before {
        Some(image) => atomic_write(&record.request.output, &image.bytes()?, image.mode, true)?,
        None => {
            fs::remove_file(&record.request.output)
                .map_err(|e| format!("remove exported file: {e}"))?;
            sync_parent(&record.request.output)?;
        }
    }
    record.state = State::Undone;
    journal.save(&record)?;
    journal.result(&record)
}

fn read_image(path: &Path, max: usize) -> Result<Option<Image>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("inspect {}: {e}", path.display())),
    };
    if !metadata.is_file() || metadata.len() > max as u64 {
        return Err(format!(
            "{} must be a regular nonsymlink file no larger than {max} bytes",
            path.display()
        ));
    }
    let mut file = File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() > max {
        return Err(format!("{} exceeds {max} bytes", path.display()));
    }
    Ok(Some(Image {
        content_base64: STANDARD.encode(bytes),
        mode: metadata.permissions().mode() & 0o7777,
    }))
}
struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn atomic_write(path: &Path, bytes: &[u8], mode: u32, replace: bool) -> Result<()> {
    let parent = path.parent().ok_or("file has no parent")?;
    let temporary = Temporary(parent.join(format!(".hearth-export-{}", Uuid::new_v4())));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary.0)
        .map_err(|e| format!("stage {}: {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("stage export: {e}"))?;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| format!("set export mode: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("persist export: {e}"))?;
    if replace {
        fs::rename(&temporary.0, path).map_err(|e| format!("replace {}: {e}", path.display()))?;
    } else {
        fs::hard_link(&temporary.0, path)
            .map_err(|e| format!("create {} without overwriting: {e}", path.display()))?;
    }
    sync_parent(path)
}
fn sync_parent(path: &Path) -> Result<()> {
    File::open(path.parent().ok_or("file has no parent")?)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("persist parent directory: {e}"))
}
