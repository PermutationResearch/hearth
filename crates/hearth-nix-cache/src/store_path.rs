use std::fmt;
use std::str::FromStr;

use crate::digest::ALPHABET;
use crate::error::Refusal;

/// The only store directory Hearth's guests and builders use. A signature covers full
/// paths, so a cache for another directory could not be verified as this one.
pub const STORE_DIR: &str = "/nix/store";

/// Characters of a store path's hash part: 160 bits in Nix's base-32.
const PATH_HASH_CHARS: usize = 32;
/// Nix's limit on the name after the hash.
const MAX_NAME_CHARS: usize = 211;

/// The hash part of a store path, which also names its narinfo.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PathHash(String);

impl PathHash {
    /// The hash, as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PathHash {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        if text.len() != PATH_HASH_CHARS {
            return Err(Refusal::malformed(
                "store path hash",
                "must be 32 characters",
            ));
        }
        if !text.bytes().all(|byte| ALPHABET.contains(&byte)) {
            return Err(Refusal::malformed(
                "store path hash",
                "has a character outside the alphabet",
            ));
        }
        Ok(Self(text.to_owned()))
    }
}

impl fmt::Display for PathHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A store path in [`STORE_DIR`]. Ordered as Nix orders them, by base name, which is
/// the order a signature lists references in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StorePath {
    hash: PathHash,
    name: String,
}

impl StorePath {
    /// Parses `<hash>-<name>`.
    ///
    /// The name follows Nix's rule, so `.gitignore` is valid and `.`, `..`, `.-x` and
    /// `..-x` are not. A team's repository can produce any name Nix allows.
    ///
    /// # Errors
    ///
    /// When the hash or name is not valid.
    pub fn from_base_name(text: &str) -> Result<Self, Refusal> {
        const FIELD: &str = "store path";
        let (hash, name) = text
            .split_once('-')
            .ok_or_else(|| Refusal::malformed(FIELD, "has no name"))?;
        let hash = hash.parse()?;
        if name.is_empty() || name.len() > MAX_NAME_CHARS {
            return Err(Refusal::malformed(
                FIELD,
                "name must be 1 to 211 characters",
            ));
        }
        if name == "." || name == ".." || name.starts_with(".-") || name.starts_with("..-") {
            return Err(Refusal::malformed(FIELD, "name is one Nix reserves"));
        }
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"+-._?=".contains(&byte);
        if !name.bytes().all(allowed) {
            return Err(Refusal::malformed(
                FIELD,
                "name has a character Nix does not allow",
            ));
        }
        Ok(Self {
            hash,
            name: name.to_owned(),
        })
    }

    /// Parses `/nix/store/<hash>-<name>`.
    ///
    /// # Errors
    ///
    /// When the text is outside [`STORE_DIR`] or its base name is not valid.
    pub fn from_full(text: &str) -> Result<Self, Refusal> {
        let base = text
            .strip_prefix(STORE_DIR)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or_else(|| Refusal::malformed("store path", "is outside the store directory"))?;
        Self::from_base_name(base)
    }

    /// The hash part.
    #[must_use]
    pub fn hash(&self) -> &PathHash {
        &self.hash
    }

    /// `<hash>-<name>`.
    #[must_use]
    pub fn base_name(&self) -> String {
        format!("{}-{}", self.hash, self.name)
    }

    /// `/nix/store/<hash>-<name>`.
    #[must_use]
    pub fn full(&self) -> String {
        format!("{STORE_DIR}/{}-{}", self.hash, self.name)
    }
}
