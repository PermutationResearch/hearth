//! Immutable selected-file snapshots and their portable, checksummed representation.
use crate::{Error, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const FORMAT: &str = "hearth-heartbox-review-v1";
pub const MAX_PACKAGE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;
pub const MAX_PATHS: usize = 64;
const MAX_DIFF_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileImage {
    pub sha256: String,
    pub bytes: u64,
    pub mode: u32,
    pub content_base64: String,
}
impl FileImage {
    pub fn content(&self) -> Result<Vec<u8>> {
        if self.bytes > MAX_IMAGE_BYTES as u64
            || self.content_base64.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4
            || !matches!(self.mode, 0o100644 | 0o100755)
        {
            return Err(Error::Invalid(
                "review requires bounded regular-file images".into(),
            ));
        }
        let bytes = STANDARD
            .decode(&self.content_base64)
            .map_err(|_| Error::Invalid("review file has invalid base64".into()))?;
        if bytes.len() as u64 != self.bytes || sha256(&bytes) != self.sha256 {
            return Err(Error::Invalid(
                "review file length or SHA-256 does not match its bytes".into(),
            ));
        }
        Ok(bytes)
    }
    fn metadata(&self) -> Value {
        json!({"sha256":self.sha256,"bytes":self.bytes,"mode":self.mode})
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub path: String,
    pub before: Option<FileImage>,
    pub after: Option<FileImage>,
}
impl FileChange {
    pub fn changed(&self) -> bool {
        self.before != self.after
    }
    pub fn image(&self, side: &str) -> Result<&FileImage> {
        let image = match side {
            "before" => &self.before,
            "after" => &self.after,
            _ => return Err(Error::Invalid("review side must be before or after".into())),
        };
        image
            .as_ref()
            .ok_or_else(|| Error::NotFound("selected file is absent on that side".into()))
    }
    fn status(&self) -> &'static str {
        match (&self.before, &self.after) {
            (None, Some(_)) => "added",
            (Some(_), None) => "deleted",
            _ if self.changed() => "modified",
            _ => "unchanged",
        }
    }
    fn summary(&self, preview: bool) -> Result<Value> {
        let before = self
            .before
            .as_ref()
            .map(FileImage::content)
            .transpose()?
            .unwrap_or_default();
        let after = self
            .after
            .as_ref()
            .map(FileImage::content)
            .transpose()?
            .unwrap_or_default();
        let text = |bytes: &[u8]| !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok();
        let is_text = text(&before) && text(&after);
        let mut result = json!({"path":self.path,"status":self.status(),
            "kind":if is_text {"text"}else{"binary"},
            "before":self.before.as_ref().map(FileImage::metadata),
            "after":self.after.as_ref().map(FileImage::metadata)});
        if preview {
            let mut diff = if is_text && self.changed() {
                whole_file_diff(&self.path, &before, &after)
            } else {
                String::new()
            };
            let truncated = diff.len() > MAX_DIFF_BYTES;
            if truncated {
                let mut end = MAX_DIFF_BYTES;
                while !diff.is_char_boundary(end) {
                    end -= 1;
                }
                diff.truncate(end);
            }
            result["diff"] = json!(diff);
            result["truncated"] = json!(truncated);
        }
        Ok(result)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewPackage {
    pub format: String,
    pub session_id: Uuid,
    pub review_id: Uuid,
    pub generation: i64,
    pub base: String,
    pub head: String,
    pub files: Vec<FileChange>,
    pub bundle_base64: String,
}
impl ReviewPackage {
    pub fn validate(&self) -> Result<()> {
        if self.format != FORMAT
            || self.session_id.is_nil()
            || self.review_id.is_nil()
            || self.generation < 0
            || !oid(&self.base)
            || !oid(&self.head)
            || serde_json::to_vec(self)?.len() > MAX_PACKAGE_BYTES
        {
            return Err(Error::Invalid(
                "invalid or oversized selected-file review package".into(),
            ));
        }
        let paths = self
            .files
            .iter()
            .map(|f| f.path.clone())
            .collect::<Vec<_>>();
        if normalize_paths(paths.clone())? != paths {
            return Err(Error::Invalid(
                "review files must have unique sorted exact paths".into(),
            ));
        }
        for file in &self.files {
            if file.before.is_none() && file.after.is_none() {
                return Err(Error::Invalid(
                    "selected file is absent from both seed and workspace".into(),
                ));
            }
            for image in [&file.before, &file.after].into_iter().flatten() {
                image.content()?;
            }
        }
        let bundle = self.bundle()?;
        if !bundle.starts_with(b"# v2 git bundle\n") && !bundle.starts_with(b"# v3 git bundle\n") {
            return Err(Error::Invalid("review requires a Git bundle".into()));
        }
        Ok(())
    }
    pub fn bundle(&self) -> Result<Vec<u8>> {
        if self.bundle_base64.len() > MAX_PACKAGE_BYTES.div_ceil(3) * 4 {
            return Err(Error::Invalid("review bundle exceeds its bound".into()));
        }
        let bytes = STANDARD
            .decode(&self.bundle_base64)
            .map_err(|_| Error::Invalid("review has invalid bundle base64".into()))?;
        if bytes.is_empty() || bytes.len() > MAX_PACKAGE_BYTES {
            return Err(Error::Invalid(
                "review has an empty or oversized bundle".into(),
            ));
        }
        Ok(bytes)
    }
    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec(self)?)
    }
    pub fn metadata(&self) -> Result<Value> {
        let bytes = self.canonical_bytes()?;
        let files = self
            .files
            .iter()
            .map(|f| f.summary(false))
            .collect::<Result<Vec<_>>>()?;
        let bundle_sha256 = sha256(&self.bundle()?);
        let manifest = json!({"format":self.format,"session_id":self.session_id,"review_id":self.review_id,
            "generation":self.generation,"base":self.base,"head":self.head,
            "bundle_sha256":bundle_sha256,"files":files});
        let files = self
            .files
            .iter()
            .map(|f| f.summary(true))
            .collect::<Result<Vec<_>>>()?;
        Ok(
            json!({"id":self.review_id,"session_id":self.session_id,"command_id":self.review_id,
            "generation":self.generation,"base":self.base,"head":self.head,
            "manifest_sha256":sha256(&serde_json::to_vec(&manifest)?),
            "sha256":sha256(&bytes),"total_bytes":bytes.len(),"bundle_sha256":bundle_sha256,"files":files}),
        )
    }
    pub fn selected_image(&self, path: &str, side: &str) -> Result<&FileImage> {
        self.files
            .iter()
            .find(|file| file.path == path)
            .ok_or_else(|| Error::NotFound("path was not selected in this review".into()))?
            .image(side)
    }
}

pub fn normalize_paths(mut paths: Vec<String>) -> Result<Vec<String>> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(Error::Invalid(
            "review requires 1..=64 exact file paths".into(),
        ));
    }
    for path in &paths {
        if path.is_empty()
            || path.len() > 4096
            || path.starts_with('/')
            || path.chars().any(char::is_control)
            || path.contains(['*', '?', '[', ']'])
            || path
                .split('/')
                .any(|p| p.is_empty() || matches!(p, "." | ".." | ".git"))
        {
            return Err(Error::Invalid(
                "review paths must be exact normalized files outside .git".into(),
            ));
        }
    }
    paths.sort();
    if paths.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::Invalid("duplicate selected review path".into()));
    }
    Ok(paths)
}
pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn whole_file_diff(path: &str, before: &[u8], after: &[u8]) -> String {
    let before = String::from_utf8_lossy(before);
    let after = String::from_utf8_lossy(after);
    let old = before.lines().count();
    let new = after.lines().count();
    let mut result = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -{},{old} +{},{new} @@\n",
        usize::from(old > 0),
        usize::from(new > 0)
    );
    for (prefix, text) in [("-", before.as_ref()), ("+", after.as_ref())] {
        for line in text.split_inclusive('\n') {
            result.push_str(prefix);
            result.push_str(line);
            if !line.ends_with('\n') {
                result.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    result
}
