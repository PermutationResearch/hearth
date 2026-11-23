use crate::digest::NarHash;
use crate::store_path::PathHash;

/// A path a reader may serve from a verified cache. Everything else is not found, and
/// the reader must answer it the same way it answers a path the team does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// `nix-cache-info`.
    CacheInfo,
    /// `<hash>.narinfo`.
    NarInfo(PathHash),
    /// `nar/<hash>.nar`.
    Nar(NarHash),
}

impl Request {
    /// Parses a request path, with or without its leading `/`.
    ///
    /// Each form is matched whole and each name is validated. Query strings and
    /// percent-encoding are not decoded: the caller passes the path as received, and they
    /// are simply not found.
    #[must_use]
    pub fn parse(path: &str) -> Option<Self> {
        let path = path.strip_prefix('/').unwrap_or(path);
        if path == "nix-cache-info" {
            return Some(Self::CacheInfo);
        }
        if let Some(name) = path.strip_prefix("nar/") {
            let hash = name.strip_suffix(".nar")?.parse().ok()?;
            return Some(Self::Nar(hash));
        }
        let hash = path.strip_suffix(".narinfo")?.parse().ok()?;
        Some(Self::NarInfo(hash))
    }

    /// The path a client asks for, without its leading `/`. Not a place to read from: the
    /// builder's metadata files must not be served, so answer with
    /// [`crate::Publication::answer`] or serve what [`crate::Publication::write_view`] wrote.
    #[must_use]
    pub fn path(&self) -> String {
        match self {
            Self::CacheInfo => "nix-cache-info".to_owned(),
            Self::NarInfo(hash) => format!("{hash}.narinfo"),
            Self::Nar(hash) => format!("nar/{hash}.nar"),
        }
    }
}
