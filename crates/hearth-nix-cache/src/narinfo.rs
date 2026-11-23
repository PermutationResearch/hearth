use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::digest::NarHash;
use crate::error::Refusal;
use crate::key::{Signature, TrustedKeys};
use crate::store_path::StorePath;

/// The largest narinfo accepted. References are the only field that grows; this holds
/// thousands of them.
pub const MAX_NARINFO_BYTES: usize = 1 << 20;

/// The most `Sig` lines on one narinfo. Each may cost a verification, here and on every
/// client, and a real path has one or two.
pub const MAX_SIGNATURES: usize = 16;

/// A narinfo with the exact form Hearth publishes, whose signatures are not yet
/// checked. [`NarInfo::verify`] is what makes it trustworthy.
///
/// `Deriver` and `CA` are checked for repetition and then dropped. No signature covers
/// them, and stock Nix acts on them: a false `CA` can fail a substitution or stop the
/// process holding the store on an assertion. Dropping them has a cost, listed in
/// docs/decisions/build-cache.md: a client records the path as having no content address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NarInfo {
    store_path: StorePath,
    nar_hash: NarHash,
    nar_size: u64,
    references: BTreeSet<StorePath>,
    signatures: Vec<Signature>,
}

/// Fields read so far. Each may appear once, except `Sig`.
#[derive(Default)]
struct Fields<'a> {
    store_path: Option<&'a str>,
    url: Option<&'a str>,
    compression: Option<&'a str>,
    file_hash: Option<&'a str>,
    file_size: Option<&'a str>,
    nar_hash: Option<&'a str>,
    nar_size: Option<&'a str>,
    references: Option<&'a str>,
    deriver: Option<&'a str>,
    content_address: Option<&'a str>,
    signatures: Vec<&'a str>,
}

fn once<'a>(
    slot: &mut Option<&'a str>,
    value: &'a str,
    field: &'static str,
) -> Result<(), Refusal> {
    if slot.replace(value).is_some() {
        return Err(Refusal::malformed(field, "appears twice"));
    }
    Ok(())
}

fn required<'a>(slot: Option<&'a str>, field: &'static str) -> Result<&'a str, Refusal> {
    slot.ok_or_else(|| Refusal::malformed(field, "is missing"))
}

/// A size, in the one spelling `to_string` would give it.
fn size(text: &str, field: &'static str) -> Result<u64, Refusal> {
    let value: u64 = text
        .parse()
        .map_err(|_| Refusal::malformed(field, "is not a size"))?;
    if value.to_string() != text {
        return Err(Refusal::malformed(field, "is not a size in canonical form"));
    }
    Ok(value)
}

fn sha256(text: &str, field: &'static str) -> Result<NarHash, Refusal> {
    text.strip_prefix("sha256:")
        .ok_or_else(|| Refusal::malformed(field, "must be sha256"))?
        .parse()
}

impl NarInfo {
    /// Parses one narinfo.
    ///
    /// Stricter than Nix, because this checks what Hearth's own builder copied:
    /// unknown fields and repeated fields are refused, `Compression` must be `none`,
    /// and `URL` must be the one file the NAR's hash names, so a narinfo cannot point
    /// a reader at another path's bytes.
    ///
    /// # Errors
    ///
    /// When anything is not in that form.
    pub fn parse(text: &str) -> Result<Self, Refusal> {
        const FIELD: &str = "narinfo";
        if text.len() > MAX_NARINFO_BYTES {
            return Err(Refusal::malformed(FIELD, "is too large"));
        }
        let body = text
            .strip_suffix('\n')
            .ok_or_else(|| Refusal::malformed(FIELD, "does not end with a newline"))?;

        let mut fields = Fields::default();
        for line in body.split('\n') {
            let (key, value) = line
                .split_once(": ")
                .ok_or_else(|| Refusal::malformed(FIELD, "has a line without a field"))?;
            match key {
                "StorePath" => once(&mut fields.store_path, value, "StorePath")?,
                "URL" => once(&mut fields.url, value, "URL")?,
                "Compression" => once(&mut fields.compression, value, "Compression")?,
                "FileHash" => once(&mut fields.file_hash, value, "FileHash")?,
                "FileSize" => once(&mut fields.file_size, value, "FileSize")?,
                "NarHash" => once(&mut fields.nar_hash, value, "NarHash")?,
                "NarSize" => once(&mut fields.nar_size, value, "NarSize")?,
                "References" => once(&mut fields.references, value, "References")?,
                "Deriver" => once(&mut fields.deriver, value, "Deriver")?,
                "CA" => once(&mut fields.content_address, value, "CA")?,
                "Sig" => fields.signatures.push(value),
                _ => return Err(Refusal::malformed(FIELD, "has an unknown field")),
            }
        }

        let store_path = StorePath::from_full(required(fields.store_path, "StorePath")?)?;

        if required(fields.compression, "Compression")? != "none" {
            return Err(Refusal::malformed("Compression", "must be none"));
        }
        let nar_hash = sha256(required(fields.nar_hash, "NarHash")?, "NarHash")?;
        let nar_size = size(required(fields.nar_size, "NarSize")?, "NarSize")?;
        // Nix cannot compute a signature for a path of unknown size, and it records an
        // unknown size as zero.
        if nar_size == 0 {
            return Err(Refusal::malformed("NarSize", "must not be zero"));
        }
        if sha256(required(fields.file_hash, "FileHash")?, "FileHash")? != nar_hash {
            return Err(Refusal::malformed(
                "FileHash",
                "must equal NarHash when uncompressed",
            ));
        }
        if size(required(fields.file_size, "FileSize")?, "FileSize")? != nar_size {
            return Err(Refusal::malformed(
                "FileSize",
                "must equal NarSize when uncompressed",
            ));
        }
        if required(fields.url, "URL")? != format!("nar/{nar_hash}.nar") {
            return Err(Refusal::malformed(
                "URL",
                "must be the file the NAR's hash names",
            ));
        }

        let mut references = BTreeSet::new();
        let listed = required(fields.references, "References")?;
        if !listed.is_empty() {
            for reference in listed.split(' ') {
                if !references.insert(StorePath::from_base_name(reference)?) {
                    return Err(Refusal::malformed("References", "lists a path twice"));
                }
            }
        }

        if fields.signatures.len() > MAX_SIGNATURES {
            return Err(Refusal::malformed("Sig", "appears too many times"));
        }
        // A line that is not a signature cannot be valid for a key, so it is treated as what
        // it is, one more signature that does not count. Nix ignores these too, and refusing
        // would let anyone's malformed signature block a path.
        let signatures = fields
            .signatures
            .into_iter()
            .filter_map(|line| line.parse().ok())
            .collect();

        Ok(Self {
            store_path,
            nar_hash,
            nar_size,
            references,
            signatures,
        })
    }

    /// What a signature covers: `1;<path>;sha256:<hash>;<size>;<references>`, with the
    /// references as full paths, sorted, joined by commas.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let references: Vec<String> = self.references.iter().map(StorePath::full).collect();
        format!(
            "1;{};sha256:{};{};{}",
            self.store_path.full(),
            self.nar_hash,
            self.nar_size,
            references.join(",")
        )
    }

    /// Checks the signatures and keeps only those valid for a trusted key. One is
    /// enough, as in Nix. Every path needs one: Nix exempts content-addressed paths and
    /// this does not, so a publication must be signed when it is copied, not only when
    /// it is built (docs/decisions/build-cache.md).
    ///
    /// # Errors
    ///
    /// When no signature is valid for a key in `keys`.
    pub fn verify(self, keys: &TrustedKeys) -> Result<VerifiedNarInfo, Refusal> {
        let fingerprint = self.fingerprint();
        let mut trusted: Vec<Signature> = self
            .signatures
            .iter()
            .filter(|signature| keys.accepts(&fingerprint, signature))
            .cloned()
            .collect();
        if trusted.is_empty() {
            return Err(Refusal::NotTrusted {
                path: self.store_path.full(),
            });
        }
        trusted.sort();
        trusted.dedup();
        Ok(VerifiedNarInfo {
            info: self,
            trusted,
        })
    }

    /// The store path this describes.
    #[must_use]
    pub fn store_path(&self) -> &StorePath {
        &self.store_path
    }

    /// The hash of the uncompressed NAR, which also names its file.
    #[must_use]
    pub fn nar_hash(&self) -> &NarHash {
        &self.nar_hash
    }

    /// The size of the uncompressed NAR.
    #[must_use]
    pub fn nar_size(&self) -> u64 {
        self.nar_size
    }

    /// The paths this one refers to, which may include itself.
    #[must_use]
    pub fn references(&self) -> &BTreeSet<StorePath> {
        &self.references
    }
}

/// A narinfo with a valid signature by a trusted key. Says nothing yet about the NAR's
/// bytes, which [`crate::verify_staged`] checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedNarInfo {
    info: NarInfo,
    trusted: Vec<Signature>,
}

impl VerifiedNarInfo {
    /// The narinfo.
    #[must_use]
    pub fn info(&self) -> &NarInfo {
        &self.info
    }

    /// The name of a key whose signature was valid: the first by name, if several were.
    #[must_use]
    pub fn signed_by(&self) -> &str {
        self.trusted
            .first()
            .expect("verify keeps at least one signature")
            .key_name()
    }

    /// The narinfo clients are given, built only from verified fields. Nothing the
    /// builder wrote that a signature does not cover can reach a client through this.
    #[must_use]
    pub fn render(&self) -> String {
        let info = &self.info;
        let references: Vec<String> = info.references.iter().map(StorePath::base_name).collect();
        let hash = &info.nar_hash;
        let size = info.nar_size;
        let mut text = format!(
            "StorePath: {}\nURL: nar/{hash}.nar\nCompression: none\nFileHash: sha256:{hash}\n\
             FileSize: {size}\nNarHash: sha256:{hash}\nNarSize: {size}\nReferences: {}\n",
            info.store_path.full(),
            references.join(" "),
        );
        for signature in &self.trusted {
            text.push_str(&format!("Sig: {signature}\n"));
        }
        text
    }

    /// Checks NAR bytes against the signed hash and size. Reads at most one byte past
    /// the signed size, so an oversized file costs no more than a correct one.
    pub(crate) fn check_nar(&self, nar: impl Read, path: &Path) -> Result<(), Refusal> {
        let mismatch = |reason| Refusal::NarMismatch {
            path: self.info.store_path.full(),
            reason,
        };
        let mut hasher = Sha256::new();
        let limit = self.info.nar_size.saturating_add(1);
        let read = io::copy(&mut nar.take(limit), &mut hasher).map_err(|source| Refusal::Io {
            path: path.to_owned(),
            source,
        })?;
        if read != self.info.nar_size {
            return Err(mismatch("is not the signed size"));
        }
        let actual = NarHash::from_bytes(hasher.finalize().into());
        if actual != self.info.nar_hash {
            return Err(mismatch("is not the signed hash"));
        }
        Ok(())
    }
}
