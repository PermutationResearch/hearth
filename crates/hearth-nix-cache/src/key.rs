use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature as DalekSignature, VerifyingKey};

use crate::error::Refusal;

const MAX_KEY_NAME_CHARS: usize = 128;

/// A name Hearth gives one of its own keys.
fn valid_own_key_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_KEY_NAME_CHARS
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// A name on a signature, which may be anyone's. Nix allows any name without a colon, so a
/// signature by a key Hearth does not know must not refuse the path. It is never served.
fn valid_signature_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_KEY_NAME_CHARS
}

/// Splits `<key name>:<base64>`, the form of both keys and signatures, into a name and
/// exactly `N` bytes.
fn named_bytes<const N: usize>(
    text: &str,
    field: &'static str,
    valid_name: fn(&str) -> bool,
) -> Result<(String, [u8; N]), Refusal> {
    let (name, encoded) = text
        .split_once(':')
        .ok_or_else(|| Refusal::malformed(field, "must be name:base64"))?;
    if !valid_name(name) {
        return Err(Refusal::malformed(field, "has an invalid key name"));
    }
    let decoded = STANDARD
        .decode(encoded)
        .map_err(|_| Refusal::malformed(field, "is not base64"))?;
    let bytes = <[u8; N]>::try_from(decoded.as_slice())
        .map_err(|_| Refusal::malformed(field, "has the wrong length"))?;
    Ok((name.to_owned(), bytes))
}

/// A team's public signing key, written as `name:base64` by
/// `nix-store --generate-binary-cache-key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    name: String,
    key: VerifyingKey,
}

impl PublicKey {
    /// The key's name, which a signature uses to say which key it means.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl FromStr for PublicKey {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        let (name, bytes) = named_bytes::<32>(text, "public key", valid_own_key_name)?;
        let key = VerifyingKey::from_bytes(&bytes)
            .map_err(|_| Refusal::malformed("public key", "is not a valid Ed25519 key"))?;
        Ok(Self { name, key })
    }
}

/// The keys a cache must be signed by. One team's keys and no others: a team is the
/// trust boundary, so the caller builds this from the team the cache belongs to.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeys(BTreeMap<String, VerifyingKey>);

impl TrustedKeys {
    /// Trusts these keys. Rotating a key means a new name.
    ///
    /// # Errors
    ///
    /// When two keys share a name.
    pub fn new(keys: impl IntoIterator<Item = PublicKey>) -> Result<Self, Refusal> {
        let mut trusted = BTreeMap::new();
        for PublicKey { name, key } in keys {
            if trusted.contains_key(&name) {
                return Err(Refusal::DuplicateKey { name });
            }
            trusted.insert(name, key);
        }
        Ok(Self(trusted))
    }

    /// Whether this signature is valid for a trusted key.
    ///
    /// Uses strict verification, which refuses the non-canonical signatures and
    /// small-order keys that libsodium, Nix's verifier, also refuses.
    pub(crate) fn accepts(&self, message: &str, signature: &Signature) -> bool {
        self.0.get(&signature.key_name).is_some_and(|key| {
            let parsed = DalekSignature::from_bytes(&signature.bytes);
            key.verify_strict(message.as_bytes(), &parsed).is_ok()
        })
    }
}

/// One `Sig:` line of a narinfo, not yet checked against any key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Signature {
    key_name: String,
    bytes: [u8; 64],
}

impl Signature {
    pub(crate) fn key_name(&self) -> &str {
        &self.key_name
    }
}

impl FromStr for Signature {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        let (key_name, bytes) = named_bytes::<64>(text, "Sig", valid_signature_name)?;
        Ok(Self { key_name, bytes })
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.key_name, STANDARD.encode(self.bytes))
    }
}
