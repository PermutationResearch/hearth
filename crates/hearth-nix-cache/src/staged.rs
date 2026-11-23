use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::digest::NarHash;
use crate::error::Refusal;
use crate::key::TrustedKeys;
use crate::narinfo::{MAX_NARINFO_BYTES, NarInfo, VerifiedNarInfo};
use crate::request::Request;
use crate::store_path::{PathHash, STORE_DIR, StorePath};

const CACHE_INFO: &str = "nix-cache-info";
const NAR_DIR: &str = "nar";
const NARINFO_SUFFIX: &str = ".narinfo";
const NAR_SUFFIX: &str = ".nar";
const MAX_CACHE_INFO_BYTES: u64 = 4 << 10;
/// Directories `nix copy` creates even when it has nothing to put in them. Nix 2.35.2
/// writes `log` and `build-trace-v2`; `realisations` is the older name of the latter.
/// Accepted only while empty, and never served: a file in one is not covered by any
/// signature this crate checks.
const EMPTY_DIRS: [&str; 3] = ["log", "build-trace-v2", "realisations"];

/// The most entries a directory of a cache may hold. A publication is one build's closure.
/// Checked while listing, so a directory of junk costs no more than this much memory.
pub const MAX_ENTRIES: usize = 1 << 17;

/// What a cache must be, as the caller knows it from its own durable record of the build.
/// Nothing here may come from the directory being checked.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    /// The outputs of the build being published. The cache must hold exactly their
    /// closure. A valid signature cannot show this: a team's key signs everything its
    /// builder builds, so a build's code could otherwise stage nothing, a subset, or
    /// another build's outputs.
    pub roots: &'a BTreeSet<StorePath>,
    /// The keys of the team this cache belongs to.
    pub keys: &'a TrustedKeys,
    /// The most NAR bytes to accept. Compared with the signed sizes before any is read.
    pub max_nar_bytes: u64,
}

/// A cache whose every path is signed by a trusted key, whose every NAR is the bytes
/// its signed hash names, and which holds exactly the closure of the expected roots.
/// Only [`verify_staged`] makes one.
///
/// The directory it was checked from must not be published as it stands: it still holds
/// the fields no signature covers, and stock Nix fails on some of them. Publish what
/// [`Publication::write_view`] writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    paths: BTreeMap<StorePath, VerifiedNarInfo>,
    by_hash: BTreeMap<PathHash, StorePath>,
    nars: BTreeMap<NarHash, u64>,
}

/// What a reader answers a [`Request`] with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Metadata to send as it is. Built from verified fields, never read from the
    /// directory, so nothing a signature does not cover reaches a client.
    Text(String),
    /// The NAR to send, from the directory [`Publication::write_view`] wrote.
    Nar { hash: NarHash, size: u64 },
}

impl Publication {
    /// The verified paths, by store path.
    #[must_use]
    pub fn paths(&self) -> &BTreeMap<StorePath, VerifiedNarInfo> {
        &self.paths
    }

    /// The size of the NAR files. A NAR two paths share counts once.
    #[must_use]
    pub fn nar_bytes(&self) -> u64 {
        self.nars
            .values()
            .fold(0, |sum, size| sum.saturating_add(*size))
    }

    /// Writes the directory to publish: a constant `nix-cache-info`, narinfos rendered from
    /// verified fields, and the NARs, into `out`, which must not exist yet.
    ///
    /// Every NAR is checked again against its signed hash as it is copied, so what is in
    /// `out` is what was checked, whatever happened to `staged` in between. Files and
    /// directories are synced before this returns, so the caller can then move `out` into
    /// place and commit its record. On an error `out` is incomplete, and the caller removes
    /// it.
    ///
    /// # Errors
    ///
    /// When `out` exists, when a NAR no longer matches, and on any filesystem error.
    pub fn write_view(&self, staged: &Path, out: &Path) -> Result<(), Refusal> {
        let out_nars = out.join(NAR_DIR);
        fs::create_dir(out).map_err(io_error(out))?;
        fs::create_dir(&out_nars).map_err(io_error(&out_nars))?;

        write_new(
            &out.join(CACHE_INFO),
            format!("StoreDir: {STORE_DIR}\n").as_bytes(),
        )?;
        let mut copied = BTreeSet::new();
        for (path, verified) in &self.paths {
            let file = format!("{}{NARINFO_SUFFIX}", path.hash());
            write_new(&out.join(file), verified.render().as_bytes())?;

            let hash = *verified.info().nar_hash();
            if copied.insert(hash) {
                let name = format!("{hash}{NAR_SUFFIX}");
                let source = staged.join(NAR_DIR).join(&name);
                let target = out_nars.join(&name);
                let writer = create_new(&target)?;
                let mut tee = Tee {
                    reader: open_regular(&source)?,
                    writer: &writer,
                };
                verified.check_nar(&mut tee, &source)?;
                writer.sync_all().map_err(io_error(&target))?;
            }
        }
        sync_dir(&out_nars)?;
        sync_dir(out)
    }

    /// The answer to a request, if this publication has one. Anything else is not found.
    #[must_use]
    pub fn answer(&self, request: &Request) -> Option<Answer> {
        match request {
            // A constant: `nix-cache-info` is unsigned, and stock Nix fails on a `Priority`
            // it cannot parse. A substituter's priority is set in its URL instead.
            Request::CacheInfo => Some(Answer::Text(format!("StoreDir: {STORE_DIR}\n"))),
            Request::NarInfo(hash) => {
                let path = self.by_hash.get(hash)?;
                Some(Answer::Text(self.paths.get(path)?.render()))
            }
            Request::Nar(hash) => self.nars.get(hash).map(|size| Answer::Nar {
                hash: *hash,
                size: *size,
            }),
        }
    }
}

/// Checks a directory `nix copy --to 'file://DIR?compression=none&secret-key=KEY'` wrote.
///
/// The caller must hold the directory immutable to whoever produced it from before this
/// call until it is published or discarded: this proves what was read, not what a writer
/// does afterwards, and entries are opened by path, so a parent directory swapped during
/// the call is not noticed. Symlinks at the final component and hard-linked files are
/// refused. The directory must hold exactly the cache and nothing else, so a build log or
/// a realisation is refused rather than kept unverified.
///
/// This reads every NAR and blocks, so call it where blocking is allowed.
///
/// # Errors
///
/// On the first thing refused, and on any filesystem error.
pub fn verify_staged(dir: &Path, expected: &Expected<'_>) -> Result<Publication, Refusal> {
    if expected.roots.is_empty() {
        return Err(Refusal::malformed("roots", "must not be empty"));
    }
    // Without its trailing slash: `lstat("link/")` follows the link.
    let dir: PathBuf = dir.components().collect();
    let metadata = fs::symlink_metadata(&dir).map_err(io_error(&dir))?;
    if !metadata.is_dir() {
        return Err(Refusal::WrongFileType {
            entry: dir.display().to_string(),
        });
    }

    let mut cache_info = false;
    let mut nar_dir = false;
    let mut narinfos = Vec::new();
    for (name, entry) in sorted_entries(&dir)? {
        let kind = entry.file_type().map_err(io_error(&entry.path()))?;
        let wrong_type = || Refusal::WrongFileType {
            entry: name.clone(),
        };
        if name == CACHE_INFO {
            if !kind.is_file() {
                return Err(wrong_type());
            }
            cache_info = true;
        } else if name == NAR_DIR {
            if !kind.is_dir() {
                return Err(wrong_type());
            }
            nar_dir = true;
        } else if EMPTY_DIRS.contains(&name.as_str()) {
            if !kind.is_dir() {
                return Err(wrong_type());
            }
            let path = entry.path();
            if fs::read_dir(&path)
                .map_err(io_error(&path))?
                .next()
                .is_some()
            {
                return Err(Refusal::UnexpectedEntry { entry: name });
            }
        } else if let Some(hash) = name.strip_suffix(NARINFO_SUFFIX) {
            let hash: PathHash = hash.parse().map_err(|_| Refusal::UnexpectedEntry {
                entry: name.clone(),
            })?;
            if !kind.is_file() {
                return Err(wrong_type());
            }
            narinfos.push((name, hash));
        } else {
            return Err(Refusal::UnexpectedEntry { entry: name });
        }
    }
    if !cache_info {
        return Err(Refusal::malformed(CACHE_INFO, "is missing"));
    }
    if !nar_dir {
        return Err(Refusal::malformed(NAR_DIR, "is missing"));
    }
    check_cache_info(&read_bounded(&dir.join(CACHE_INFO), MAX_CACHE_INFO_BYTES)?)?;

    let nar_path = dir.join(NAR_DIR);
    let mut nar_files = BTreeSet::new();
    for (name, entry) in sorted_entries(&nar_path)? {
        let kind = entry.file_type().map_err(io_error(&entry.path()))?;
        if !kind.is_file() {
            return Err(Refusal::WrongFileType { entry: name });
        }
        nar_files.insert(name);
    }

    // Everything that needs no NAR's bytes is settled before any is read, so a cache that
    // fails costs no hashing and a large one is refused by its signed sizes alone.
    let limit = u64::try_from(MAX_NARINFO_BYTES).expect("the narinfo limit fits in u64");
    let mut paths = BTreeMap::new();
    let mut by_hash = BTreeMap::new();
    for (file, hash) in narinfos {
        let info = NarInfo::parse(&read_bounded(&dir.join(&file), limit)?)?;
        if info.store_path().hash() != &hash {
            return Err(Refusal::Misfiled {
                file,
                path: info.store_path().full(),
            });
        }
        let verified = info.verify(expected.keys)?;
        by_hash.insert(hash, verified.info().store_path().clone());
        // Each file name is unique and holds its path's hash, so no path repeats here.
        paths.insert(verified.info().store_path().clone(), verified);
    }
    check_closure(&paths, expected.roots)?;

    let nars: BTreeMap<NarHash, u64> = paths
        .values()
        .map(|path| (*path.info().nar_hash(), path.info().nar_size()))
        .collect();
    let total = nars
        .values()
        .fold(0u64, |sum, size| sum.saturating_add(*size));
    if total > expected.max_nar_bytes {
        return Err(Refusal::malformed("publication", "is over the byte limit"));
    }

    let nar_file = |hash: &NarHash| format!("{hash}{NAR_SUFFIX}");
    if let Some(verified) = paths
        .values()
        .find(|path| !nar_files.contains(&nar_file(path.info().nar_hash())))
    {
        return Err(Refusal::NarMismatch {
            path: verified.info().store_path().full(),
            reason: "is missing",
        });
    }
    let named: BTreeSet<String> = nars.keys().map(nar_file).collect();
    if let Some(unused) = nar_files.difference(&named).next() {
        return Err(Refusal::UnexpectedEntry {
            entry: format!("{NAR_DIR}/{unused}"),
        });
    }

    let mut checked = BTreeSet::new();
    for verified in paths.values() {
        // A NAR two paths share is read once, unless their signed sizes differ.
        let info = verified.info();
        if checked.insert((*info.nar_hash(), info.nar_size())) {
            let path = nar_path.join(nar_file(info.nar_hash()));
            verified.check_nar(open_regular(&path)?, &path)?;
        }
    }
    Ok(Publication {
        paths,
        by_hash,
        nars,
    })
}

/// The cache must be the closure of the roots: every root and everything they reach is
/// present, and nothing else is.
fn check_closure(
    paths: &BTreeMap<StorePath, VerifiedNarInfo>,
    roots: &BTreeSet<StorePath>,
) -> Result<(), Refusal> {
    let mut reached = BTreeSet::new();
    let mut pending = Vec::new();
    for root in roots {
        if !paths.contains_key(root) {
            return Err(Refusal::MissingRoot { root: root.full() });
        }
        pending.push(root);
    }
    while let Some(path) = pending.pop() {
        if !reached.insert(path) {
            continue;
        }
        let verified = paths.get(path).expect("only paths in the cache are pushed");
        for reference in verified.info().references() {
            if !paths.contains_key(reference) {
                return Err(Refusal::MissingReference {
                    path: path.full(),
                    reference: reference.full(),
                });
            }
            pending.push(reference);
        }
    }
    if let Some(extra) = paths.keys().find(|path| !reached.contains(path)) {
        return Err(Refusal::UnexpectedPath { path: extra.full() });
    }
    Ok(())
}

/// `StoreDir` must be the one store directory signatures cover. The other fields Nix
/// writes are ignored, because this file is never served: see [`Publication::answer`].
fn check_cache_info(text: &str) -> Result<(), Refusal> {
    let mut store_dir = false;
    for line in text.lines() {
        let (key, value) = line
            .split_once(": ")
            .ok_or_else(|| Refusal::malformed(CACHE_INFO, "has a line without a field"))?;
        match key {
            "StoreDir" if value == STORE_DIR => store_dir = true,
            "StoreDir" => return Err(Refusal::malformed(CACHE_INFO, "names another store")),
            "WantMassQuery" | "Priority" => {}
            _ => return Err(Refusal::malformed(CACHE_INFO, "has an unknown field")),
        }
    }
    if store_dir {
        Ok(())
    } else {
        Err(Refusal::malformed(CACHE_INFO, "names no store"))
    }
}

/// A directory's entries, sorted so the first refusal does not depend on directory
/// order. A name that is not UTF-8 is refused: no valid entry has one.
fn sorted_entries(dir: &Path) -> Result<BTreeMap<String, fs::DirEntry>, Refusal> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(io_error(dir))? {
        if entries.len() >= MAX_ENTRIES {
            return Err(Refusal::malformed("directory", "has too many entries"));
        }
        let entry = entry.map_err(io_error(dir))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| Refusal::UnexpectedEntry {
                entry: name.to_string_lossy().into_owned(),
            })?;
        entries.insert(name, entry);
    }
    Ok(entries)
}

/// Opens a regular file with one link, refusing a symlink swapped in after the directory
/// was listed. `O_NONBLOCK` keeps a FIFO swapped in the same way from blocking the open.
fn open_regular(path: &Path) -> Result<File, Refusal> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error(path))?;
    let metadata = file.metadata().map_err(io_error(path))?;
    let entry = || path.display().to_string();
    if !metadata.is_file() {
        return Err(Refusal::WrongFileType { entry: entry() });
    }
    if metadata.nlink() != 1 {
        return Err(Refusal::HardLinked { entry: entry() });
    }
    Ok(file)
}

fn create_new(path: &Path) -> Result<File, Refusal> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_error(path))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    let mut file = create_new(path)?;
    file.write_all(bytes).map_err(io_error(path))?;
    file.sync_all().map_err(io_error(path))
}

fn sync_dir(path: &Path) -> Result<(), Refusal> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(io_error(path))
}

/// Writes what it reads, so the bytes written are the bytes that were checked.
struct Tee<'a, R> {
    reader: R,
    writer: &'a File,
}

impl<R: Read> Read for Tee<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.reader.read(buffer)?;
        let mut writer = self.writer;
        writer.write_all(&buffer[..read])?;
        Ok(read)
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<String, Refusal> {
    let mut bytes = Vec::new();
    open_regular(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_error(path))?;
    if u64::try_from(bytes.len()).map_or(true, |read| read > limit) {
        return Err(Refusal::malformed("cache file", "is too large"));
    }
    String::from_utf8(bytes).map_err(|_| Refusal::malformed("cache file", "is not UTF-8"))
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> Refusal + '_ {
    move |source| Refusal::Io {
        path: PathBuf::from(path),
        source,
    }
}
