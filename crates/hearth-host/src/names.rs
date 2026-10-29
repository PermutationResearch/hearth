//! Validation for host-managed machine and image names.

use crate::{Result, bail};

/// Maximum machine or image name length in bytes.
pub const MAX_NAME_LEN: usize = 40;

/// Machine and image names become DNS labels, ZFS dataset components and
/// directory names, so they are restricted to lowercase DNS-label syntax.
/// Names must start with an ASCII lowercase letter, contain only lowercase
/// letters, digits or hyphens, and not end in a hyphen. `kind` labels the
/// diagnostic; it does not change validation.
pub fn validate(kind: &str, name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= MAX_NAME_LEN
        && bytes[0].is_ascii_lowercase()
        && bytes[bytes.len() - 1] != b'-'
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !ok {
        bail!(
            "invalid {kind} name {name:?}: use 1-{MAX_NAME_LEN} of a-z, 0-9 and '-', starting with a letter and not ending with '-'"
        );
    }
    Ok(())
}
