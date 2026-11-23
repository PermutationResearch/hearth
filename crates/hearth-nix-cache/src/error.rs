use std::fmt;
use std::io;
use std::path::PathBuf;

/// Why a cache, or a part of one, was refused.
///
/// Text taken from a cache is shown with `{:?}`, so it cannot forge a log line.
#[derive(Debug)]
#[non_exhaustive]
pub enum Refusal {
    /// A value does not have the exact form this crate accepts.
    Malformed {
        field: &'static str,
        reason: &'static str,
    },
    /// No signature on the path was valid for a trusted key.
    NotTrusted { path: String },
    /// A NAR is missing, or is not the bytes its signed hash names.
    NarMismatch { path: String, reason: &'static str },
    /// A narinfo's file name does not name the store path inside it.
    Misfiled { file: String, path: String },
    /// A path refers to a path the cache does not hold.
    MissingReference { path: String, reference: String },
    /// A root the caller named is not in the cache.
    MissingRoot { root: String },
    /// A path is in the cache but outside the closure of the roots, so it belongs to
    /// something other than the build being published.
    UnexpectedPath { path: String },
    /// A file has another hard link, so someone else may be able to change it.
    HardLinked { entry: String },
    /// Two keys share a name, so a signature could not say which it means.
    DuplicateKey { name: String },
    /// A directory holds something no narinfo accounts for.
    UnexpectedEntry { entry: String },
    /// An entry is a symlink or other non-regular file where a file is required, or
    /// the reverse for a directory.
    WrongFileType { entry: String },
    /// The filesystem failed while reading.
    Io { path: PathBuf, source: io::Error },
}

impl Refusal {
    pub(crate) fn malformed(field: &'static str, reason: &'static str) -> Self {
        Self::Malformed { field, reason }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { field, reason } => write!(f, "{field}: {reason}"),
            Self::NotTrusted { path } => write!(f, "{path:?} has no valid trusted signature"),
            Self::NarMismatch { path, reason } => write!(f, "the NAR of {path:?} {reason}"),
            Self::Misfiled { file, path } => write!(f, "{file:?} holds the narinfo of {path:?}"),
            Self::MissingReference { path, reference } => {
                write!(
                    f,
                    "{path:?} refers to {reference:?}, which is not in the cache"
                )
            }
            Self::MissingRoot { root } => write!(f, "the root {root:?} is not in the cache"),
            Self::UnexpectedPath { path } => {
                write!(f, "{path:?} is outside the closure of the roots")
            }
            Self::HardLinked { entry } => write!(f, "{entry:?} has another hard link"),
            Self::DuplicateKey { name } => write!(f, "two trusted keys are named {name:?}"),
            Self::UnexpectedEntry { entry } => write!(f, "unexpected entry {entry:?}"),
            Self::WrongFileType { entry } => write!(f, "{entry:?} has the wrong file type"),
            Self::Io { path, source } => write!(f, "reading {path:?}: {source}"),
        }
    }
}

impl std::error::Error for Refusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
