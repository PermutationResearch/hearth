//! Content-addressed snapshot files under a trusted, pre-existing directory.
//!
//! The caller publishes the digest in the authoritative journal only after
//! `put` returns. A file without a journal entry is an orphan, not a commit.
use crate::{MAX_SNAPSHOT_BYTES, Machine, SnapshotBytes, protocol::hex};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// A snapshot store. The caller must provision and protect its directory.
#[derive(Clone, Debug)]
pub struct Store {
    directory: PathBuf,
}

impl Store {
    pub fn open(directory: &Path) -> io::Result<Self> {
        if !fs::metadata(directory)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "snapshot store is not a directory",
            ));
        }
        Ok(Self {
            directory: directory.to_path_buf(),
        })
    }

    /// Sync the bytes before making the digest-addressed name visible.
    pub fn put(&self, snapshot: &SnapshotBytes) -> io::Result<()> {
        Machine::restore(&snapshot.bytes, &snapshot.sha256)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.directory)?;
        temp.write_all(&snapshot.bytes)?;
        temp.as_file().sync_all()?;
        let path = self.directory.join(hex(&snapshot.sha256));
        match temp.persist_noclobber(&path) {
            Ok(_) => {}
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                // Never replace existing data, even if it has been damaged.
                let existing = self.read(&snapshot.sha256)?;
                if existing != snapshot.bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "snapshot bytes differ",
                    ));
                }
            }
            Err(error) => return Err(error.error),
        }
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    /// Read a bounded snapshot and verify it against the journaled digest.
    pub fn read(&self, digest: &[u8; 32]) -> io::Result<Vec<u8>> {
        let file = File::open(self.directory.join(hex(digest)))?;
        let mut bytes = Vec::new();
        file.take((MAX_SNAPSHOT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES || <[u8; 32]>::from(Sha256::digest(&bytes)) != *digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot digest or size mismatch",
            ));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Machine, parse};

    #[test]
    fn stored_snapshot_is_durable_and_corruption_is_detected() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let snapshot = Machine::new(parse("call search {}\nreturn").unwrap(), 10)
            .snapshot()
            .unwrap();
        store.put(&snapshot).unwrap();
        store.put(&snapshot).unwrap();
        assert_eq!(store.read(&snapshot.sha256).unwrap(), snapshot.bytes);
        fs::write(directory.path().join(hex(&snapshot.sha256)), b"damaged").unwrap();
        assert_eq!(
            store.read(&snapshot.sha256).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            store.put(&snapshot).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
