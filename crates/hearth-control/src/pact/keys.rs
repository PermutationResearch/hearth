//! Protected installation signing keys and person-bound credential encryption.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::EncodingKey;
use jsonwebtoken::jwk::JwkSet;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::pkcs8::DecodePrivateKey;
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::secret::{base64url, random_bytes};
use crate::{Error, Result};

/// A PA signing identity and encryption key derived from its protected scalar.
///
/// Deliberately has no `Debug` implementation: it owns private key material.
pub struct Keys {
    issuer: String,
    kid: String,
    signing: EncodingKey,
    public: JwkSet,
    credentials: LessSafeKey,
}

/// Each outgoing PA token uses the reference protocol signer's two-minute TTL.
const TOKEN_TTL_SECS: u64 = 120;
/// AES-GCM uses a fresh 96-bit nonce for each credential envelope.
const NONCE_LEN: usize = 12;

impl Keys {
    /// Load an existing, protected PKCS#8 P-256 PEM; never create a key at boot.
    ///
    /// # Errors
    /// Rejects an invalid issuer, an unprotected file, or non-P-256 key material.
    pub fn from_pem_file(issuer: &str, path: &Path) -> Result<Self> {
        validate_issuer(issuer)?;
        let pem = crate::gateway_grants::protected_key(path, true)?;
        let text = std::str::from_utf8(&pem)
            .map_err(|_| Error::Invalid("invalid PACT signing PEM".into()))?;
        let secret = p256::SecretKey::from_pkcs8_pem(text)
            .map_err(|_| Error::Invalid("PACT signing key must be PKCS#8 P-256".into()))?;
        let signing = EncodingKey::from_ec_pem(&pem)
            .map_err(|_| Error::Invalid("invalid PACT signing PEM".into()))?;
        let point = secret.public_key().to_encoded_point(false);
        let (Some(x), Some(y)) = (point.x(), point.y()) else {
            return Err(Error::Invalid("invalid PACT public point".into()));
        };
        let kid = base64url(&Sha256::digest(point.as_bytes()));
        let public = hearth_pact::jwks(&[(&kid, &base64url(x), &base64url(y))])
            .map_err(|_| Error::Invalid("invalid PACT public key".into()))?;
        // Derive from the scalar, not PEM formatting, so a harmless PEM rewrite
        // does not strand credentials. Keep encryption separate from signing.
        let mut digest = Sha256::new();
        digest.update(b"hearth/pact/credential-encryption/v1\0");
        digest.update(secret.to_bytes());
        let credentials = LessSafeKey::new(
            UnboundKey::new(&aead::AES_256_GCM, &digest.finalize())
                .map_err(|_| Error::Internal("PACT encryption key initialization failed".into()))?,
        );
        Ok(Self {
            issuer: issuer.to_owned(),
            kid,
            signing,
            public,
            credentials,
        })
    }

    /// The public-only JWKS registered with remote Providers.
    pub fn jwks(&self) -> &JwkSet {
        &self.public
    }

    /// Sign a short-lived credential for this person and assigned audience.
    ///
    /// # Errors
    /// Fails if the system clock precedes the epoch or the audience is invalid.
    pub fn token(&self, person: Uuid, audience: &str) -> Result<String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Internal("PACT signing clock is before the epoch".into()))?
            .as_secs();
        let exp = now
            .checked_add(TOKEN_TTL_SECS)
            .ok_or_else(|| Error::Internal("PACT signing clock overflow".into()))?;
        hearth_pact::mint(
            &hearth_pact::PaJwt {
                iss: self.issuer.clone(),
                sub: person.to_string(),
                aud: audience.to_owned(),
                iat: now,
                exp,
                jti: Some(Uuid::new_v4().to_string()),
            },
            &self.signing,
            &self.kid,
        )
        .map_err(|_| Error::Invalid("cannot sign PACT credential".into()))
    }

    /// Encrypt a credential, binding its ciphertext to one person and Brand.
    ///
    /// # Errors
    /// Fails if operating-system randomness or authenticated encryption fails.
    pub fn seal(&self, person: Uuid, brand: Uuid, plaintext: &[u8]) -> Result<Vec<u8>> {
        let random = random_bytes(NONCE_LEN)?;
        let nonce_bytes: [u8; NONCE_LEN] = random
            .as_slice()
            .try_into()
            .map_err(|_| Error::Internal("PACT credential nonce initialization failed".into()))?;
        let mut encrypted = plaintext.to_vec();
        self.credentials
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(binding(person, brand)),
                &mut encrypted,
            )
            .map_err(|_| Error::Internal("PACT credential encryption failed".into()))?;
        let mut envelope = Vec::with_capacity(NONCE_LEN + encrypted.len());
        envelope.extend_from_slice(&nonce_bytes);
        envelope.extend_from_slice(&encrypted);
        Ok(envelope)
    }

    /// Open a credential only for the person and Brand that stored it.
    ///
    /// # Errors
    /// Rejects corruption, another owner, or credentials from a different key.
    pub fn open(&self, person: Uuid, brand: Uuid, envelope: &[u8]) -> Result<Vec<u8>> {
        let invalid =
            || Error::Invalid("PACT credential cannot be opened; reconnect the Brand".into());
        if envelope.len() < NONCE_LEN + aead::AES_256_GCM.tag_len() {
            return Err(invalid());
        }
        let nonce: [u8; NONCE_LEN] = envelope[..NONCE_LEN].try_into().map_err(|_| invalid())?;
        let mut encrypted = envelope[NONCE_LEN..].to_vec();
        let plaintext = self
            .credentials
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(binding(person, brand)),
                &mut encrypted,
            )
            .map_err(|_| invalid())?;
        Ok(plaintext.to_vec())
    }
}

fn binding(person: Uuid, brand: Uuid) -> [u8; 32] {
    let mut binding = [0; 32];
    binding[..16].copy_from_slice(person.as_bytes());
    binding[16..].copy_from_slice(brand.as_bytes());
    binding
}

fn validate_issuer(issuer: &str) -> Result<()> {
    let invalid = || {
        Error::Invalid(
            "PACT issuer must be an HTTPS URL without credentials, query or fragment".into(),
        )
    };
    let parsed = url::Url::parse(issuer).map_err(|_| invalid())?;
    let loopback = match parsed.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    if issuer.chars().any(char::is_whitespace)
        || parsed.host().is_none()
        || (parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback))
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    // Reuse the repository's published P-256 fixture without duplicating key text.
    const PEM: &str = include_str!("../../tests/fixtures/attacker.p8.pem");

    struct Fixture {
        dir: PathBuf,
        pem: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("hearth-pact-key-{}", Uuid::new_v4()));
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let pem = dir.join("pact_es256.pem");
            fs::write(&pem, PEM).unwrap();
            fs::set_permissions(&pem, fs::Permissions::from_mode(0o600)).unwrap();
            Self { dir, pem }
        }

        fn keys(&self) -> Keys {
            Keys::from_pem_file("https://hearth.test", &self.pem).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn public_jwks_verifies_person_and_assigned_audience() {
        let fixture = Fixture::new();
        let keys = fixture.keys();
        let person = Uuid::new_v4();
        let token = keys.token(person, "assigned-audience").unwrap();
        let claims = hearth_pact::verify(
            &token,
            keys.jwks(),
            "https://hearth.test",
            "assigned-audience",
        )
        .unwrap();
        assert_eq!(claims.sub, person.to_string());
        assert_eq!(claims.exp - claims.iat, TOKEN_TTL_SECS);
        let public = serde_json::to_value(keys.jwks()).unwrap();
        assert!(
            public["keys"][0].get("d").is_none(),
            "JWKS must be public-only"
        );
        assert!(hearth_pact::verify(&token, keys.jwks(), "https://hearth.test", "other").is_err());
        assert!(keys.token(person, "").is_err());
    }

    #[test]
    fn credentials_survive_reload_but_not_corruption_or_owner_substitution() {
        let fixture = Fixture::new();
        let keys = fixture.keys();
        let person = Uuid::new_v4();
        let brand = Uuid::new_v4();
        let plaintext = b"opaque-provider-credential";
        let encrypted = keys.seal(person, brand, plaintext).unwrap();
        assert_ne!(
            encrypted,
            keys.seal(person, brand, plaintext).unwrap(),
            "encryptions need fresh nonces"
        );
        assert_eq!(
            fixture.keys().open(person, brand, &encrypted).unwrap(),
            plaintext
        );
        assert!(keys.open(Uuid::new_v4(), brand, &encrypted).is_err());
        assert!(keys.open(person, Uuid::new_v4(), &encrypted).is_err());
        let mut corrupted = encrypted.clone();
        corrupted[NONCE_LEN] ^= 1;
        assert!(keys.open(person, brand, &corrupted).is_err());
        assert!(keys.open(person, brand, &encrypted[..NONCE_LEN]).is_err());
    }

    #[test]
    fn signing_refuses_unprotected_symlink_and_malformed_key_files() {
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.pem, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Keys::from_pem_file("https://hearth.test", &fixture.pem).is_err());
        fs::set_permissions(&fixture.pem, fs::Permissions::from_mode(0o600)).unwrap();
        let link = fixture.dir.join("linked.pem");
        symlink(&fixture.pem, &link).unwrap();
        assert!(Keys::from_pem_file("https://hearth.test", &link).is_err());
        fs::write(&fixture.pem, "not a PEM").unwrap();
        assert!(Keys::from_pem_file("https://hearth.test", &fixture.pem).is_err());
    }

    #[test]
    fn issuer_rejects_credentials_and_remote_cleartext() {
        let fixture = Fixture::new();
        for issuer in [
            "http://remote.test",
            "https://name:password@hearth.test",
            "https://hearth.test?token=secret",
            "https://hearth.test#fragment",
            " https://hearth.test",
            "file:///tmp/key",
        ] {
            assert!(
                Keys::from_pem_file(issuer, &fixture.pem).is_err(),
                "issuer {issuer}"
            );
        }
        for issuer in [
            "http://localhost:3002",
            "http://127.0.0.1:3002",
            "http://[::1]:3002",
        ] {
            assert!(
                Keys::from_pem_file(issuer, &fixture.pem).is_ok(),
                "issuer {issuer}"
            );
        }
    }
}
