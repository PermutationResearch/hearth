//! Checks a Nix binary cache before Hearth publishes it (docs/plans/build-cache.md,
//! piece 2).
//!
//! A cache arrives as a directory `nix copy --to 'file://DIR?compression=none&secret-key=KEY'`
//! wrote on the team's builder, so every path is signed, content-addressed ones included.
//! [`verify_staged`] is the only way to get a [`Publication`], so holding one means
//! every narinfo parsed, every path was signed by a key the team trusts, every NAR
//! matched its signed hash, and the directory holds exactly the closure of the build's
//! outputs.
//!
//! [`Publication::write_view`] writes the directory to publish, and a [`Request`] names the
//! only paths a reader may serve. Metadata comes from verified fields, never from the
//! builder's files: no signature covers `nix-cache-info`, `Deriver` or `CA`, and stock Nix
//! acts on all three.
//!
//! Only uncompressed NARs are accepted. The signature covers the hash of the
//! uncompressed NAR, so this lets a host check it without running a decompressor over
//! bytes it has not verified. A dataset can compress them instead.
//!
//! The team is not known here: the caller chooses which [`TrustedKeys`] and roots apply.

mod digest;
mod error;
mod key;
mod narinfo;
mod request;
mod staged;
mod store_path;

pub use digest::NarHash;
pub use error::Refusal;
pub use key::{PublicKey, TrustedKeys};
pub use narinfo::{MAX_NARINFO_BYTES, MAX_SIGNATURES, NarInfo, VerifiedNarInfo};
pub use request::Request;
pub use staged::{Answer, Expected, MAX_ENTRIES, Publication, verify_staged};
pub use store_path::{PathHash, STORE_DIR, StorePath};
