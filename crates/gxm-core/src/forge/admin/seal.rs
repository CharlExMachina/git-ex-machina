//! Sealing a secret for GitHub: libsodium's sealed box, with the repository's public key, done
//! here, so a secret's value never leaves this computer readable and nobody can read it back.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dryoc::dryocbox::{PublicKey, VecBox};

/// `value` sealed with `key` (the provider's public key, base64), as base64.
pub fn seal(key: &str, value: &str) -> Result<String, String> {
    let bytes = STANDARD.decode(key.trim()).map_err(|e| format!("the repository's key isn't base64: {e}"))?;
    let key = PublicKey::try_from(bytes.as_slice()).map_err(|_| "the repository's key isn't 32 bytes".to_owned())?;
    let sealed = VecBox::seal_to_vecbox(value.as_bytes(), &key).map_err(|_| "sealing the secret failed".to_owned())?;
    Ok(STANDARD.encode(sealed.to_vec()))
}

#[cfg(test)]
mod tests {
    use dryoc::dryocbox::StackKeyPair;

    use super::*;

    #[test]
    fn only_the_secret_key_of_the_repository_opens_a_sealed_value() {
        let keys = StackKeyPair::generate();
        let public = STANDARD.encode(&keys.public_key);
        let sealed = seal(&public, "codecov-token-123").unwrap();
        let received = VecBox::from_sealed_bytes(&STANDARD.decode(&sealed).unwrap()).unwrap();
        let opened = received.open_to_vec(&keys).unwrap();
        assert_eq!(String::from_utf8(opened).unwrap(), "codecov-token-123");
        assert!(received.open_to_vec(&StackKeyPair::generate()).is_err());
        // Sealing is randomised: the same value seals differently each time.
        assert_ne!(seal(&public, "codecov-token-123").unwrap(), sealed);
        assert!(seal("not base64!", "x").is_err());
        assert!(seal(&STANDARD.encode([1; 31]), "x").is_err());
    }
}
