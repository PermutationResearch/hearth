use crate::*;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

const LEASE_DOMAIN: &[u8] = b"hearth.guest-session.lease.v1\0";
const BINDING_DOMAIN: &[u8] = b"hearth.guest-session.binding.v1\0";

impl SignedLease {
    /// The issuer signs typed claims; this does not admit a process or validate its environment.
    pub fn sign(claims: LeaseClaims, key: &SigningKey) -> Result<Self, Error> {
        let signature = hex(&key.sign(&canonical(LEASE_DOMAIN, &claims)?).to_bytes());
        Ok(Self { claims, signature })
    }
    /// Bound wire allocation before deserialization. Unknown/duplicate fields are rejected.
    pub fn from_json(bytes: &[u8], max_bytes: usize) -> Result<Self, Error> {
        if bytes.len() > max_bytes {
            return Err(Error::Invalid("lease wire bytes"));
        }
        serde_json::from_slice(bytes).map_err(|_| Error::Invalid("lease document"))
    }
    pub(crate) fn verify_signature(&self, key: &VerifyingKey) -> Result<(), Error> {
        let signature = decode_signature(&self.signature)?;
        key.verify_strict(&canonical(LEASE_DOMAIN, &self.claims)?, &signature)
            .map_err(|_| Error::Signature)
    }
}
/// Identifies all immutable binding fields; native provider IDs never enter this authority digest.
pub fn binding_digest(binding: &LaunchBinding) -> Result<String, Error> {
    Ok(hex(&Sha256::digest(canonical(BINDING_DOMAIN, binding)?)))
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn decode_signature(text: &str) -> Result<Signature, Error> {
    if text.len() != 128 {
        return Err(Error::Signature);
    }
    fn digit(b: u8) -> Result<u8, Error> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            _ => Err(Error::Signature),
        }
    }
    let mut bytes = [0u8; 64];
    for (i, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        bytes[i] = digit(pair[0])? * 16 + digit(pair[1])?;
    }
    Ok(Signature::from_bytes(&bytes))
}
/// Compact JSON, recursively sorted ASCII object keys, typed integers, no floats.
/// Explicitly domain separated; never sign a generic JSON map or provider payload.
pub(crate) fn canonical<T: Serialize>(domain: &[u8], value: &T) -> Result<Vec<u8>, Error> {
    fn append(value: &Value, out: &mut Vec<u8>) -> Result<(), Error> {
        match value {
            Value::Object(map) => {
                out.push(b'{');
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort();
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    out.extend(
                        serde_json::to_vec(key).map_err(|_| Error::Invalid("canonical JSON"))?,
                    );
                    out.push(b':');
                    append(&map[key], out)?;
                }
                out.push(b'}');
            }
            Value::Array(values) => {
                out.push(b'[');
                for (i, value) in values.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    append(value, out)?;
                }
                out.push(b']');
            }
            Value::Number(number) if number.is_f64() => {
                return Err(Error::Invalid("floating point claims"));
            }
            value => {
                out.extend(serde_json::to_vec(value).map_err(|_| Error::Invalid("canonical JSON"))?)
            }
        }
        Ok(())
    }
    let mut out = domain.to_vec();
    append(
        &serde_json::to_value(value).map_err(|_| Error::Invalid("claims"))?,
        &mut out,
    )?;
    Ok(out)
}
