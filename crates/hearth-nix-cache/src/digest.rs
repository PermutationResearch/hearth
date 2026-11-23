use std::fmt;
use std::str::FromStr;

use crate::error::Refusal;

/// Nix's base-32 alphabet. It omits `e`, `o`, `t` and `u`.
pub(crate) const ALPHABET: &[u8; 32] = b"0123456789abcdfghijklmnpqrsvwxyz";

/// Characters of a SHA-256 in Nix's base-32: 256 bits at 5 bits each, rounded up.
const SHA256_CHARS: usize = 52;
const SHA256_BYTES: usize = 32;

/// A SHA-256, written the way Nix writes it. Nix's base-32 runs from the last byte to
/// the first, so it is not RFC 4648.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NarHash([u8; SHA256_BYTES]);

impl NarHash {
    /// The hash with these bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; SHA256_BYTES]) -> Self {
        Self(bytes)
    }

    /// The hash's bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; SHA256_BYTES] {
        &self.0
    }
}

impl FromStr for NarHash {
    type Err = Refusal;

    /// Parses 52 base-32 characters. 52 characters hold 260 bits, so a text whose top 4
    /// bits are set names no hash and is refused: each hash has one spelling.
    fn from_str(text: &str) -> Result<Self, Refusal> {
        const FIELD: &str = "hash";
        if text.len() != SHA256_CHARS {
            return Err(Refusal::malformed(FIELD, "must be 52 characters"));
        }
        let mut bytes = [0u8; SHA256_BYTES];
        for (position, character) in text.bytes().enumerate() {
            let digit = ALPHABET
                .iter()
                .position(|candidate| *candidate == character)
                .ok_or_else(|| Refusal::malformed(FIELD, "has a character outside the alphabet"))?;
            let bit = (SHA256_CHARS - 1 - position) * 5;
            let shifted =
                u16::try_from(digit).expect("a position in a 32-byte alphabet fits") << (bit % 8);
            let [low, high] = shifted.to_le_bytes();
            bytes[bit / 8] |= low;
            match bytes.get_mut(bit / 8 + 1) {
                Some(next) => *next |= high,
                None if high != 0 => {
                    return Err(Refusal::malformed(FIELD, "overflows 256 bits"));
                }
                None => {}
            }
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for NarHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for position in (0..SHA256_CHARS).rev() {
            let bit = position * 5;
            let low = u16::from(self.0[bit / 8]);
            let high = self.0.get(bit / 8 + 1).copied().map_or(0, u16::from);
            let digit = ((low | (high << 8)) >> (bit % 8)) & 0x1f;
            let character = ALPHABET[usize::from(digit)];
            write!(f, "{}", char::from(character))?;
        }
        Ok(())
    }
}
