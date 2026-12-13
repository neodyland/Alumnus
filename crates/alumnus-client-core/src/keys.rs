use russh::keys::{
    self, HashAlg, PrivateKey,
    ssh_key::{LineEnding, private::RsaKeypair},
};
use zeroize::Zeroizing;

use russh::keys::Algorithm;
pub use russh::keys::EcdsaCurve;

#[derive(Clone, Copy)]
pub enum KeyGeneration {
    Ed25519,
    Ecdsa(EcdsaCurve),
    Rsa(usize),
    MlDsa(MlDsaParameterSet),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum MlDsaParameterSet {
    MlDsa44Ed25519,
    MlDsa87P384,
}

impl MlDsaParameterSet {
    pub fn label(self) -> &'static str {
        match self {
            Self::MlDsa44Ed25519 => "ML-DSA-44 + Ed25519",
            Self::MlDsa87P384 => "ML-DSA-87 + ECDSA P-384",
        }
    }

    fn algorithm(self) -> Algorithm {
        match self {
            Self::MlDsa44Ed25519 => Algorithm::MlDsa44Ed25519,
            Self::MlDsa87P384 => Algorithm::MlDsa87P384,
        }
    }
}

pub struct KeyInfo {
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
}

pub fn encrypted_pem(secret: &str) -> bool {
    secret.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || secret.contains("Proc-Type: 4,ENCRYPTED")
}

pub fn describe(secret: &str, passphrase: Option<&str>) -> Result<KeyInfo, keys::Error> {
    // The OpenSSH format exposes the public half even when its private half is encrypted.
    let key = match passphrase {
        None => {
            PrivateKey::from_openssh(secret).or_else(|_| keys::decode_secret_key(secret, None))?
        }
        Some(passphrase) => keys::decode_secret_key(secret, Some(passphrase))?,
    };
    Ok(KeyInfo {
        algorithm: key.algorithm().as_str().to_owned(),
        public_key: key.public_key().to_openssh()?,
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
    })
}

pub fn is_shareable_private_key(secret: &str, passphrase: Option<&str>) -> bool {
    keys::decode_secret_key(secret, passphrase)
        .is_ok_and(|key| !key.algorithm().as_str().starts_with("sk-"))
}

pub fn generate(
    generation: KeyGeneration,
    passphrase: Option<&str>,
) -> Result<Zeroizing<String>, keys::Error> {
    let mut rng = rand::rng();
    let key = match generation {
        KeyGeneration::Ed25519 => PrivateKey::random(&mut rng, Algorithm::Ed25519)?,
        KeyGeneration::Ecdsa(curve) => PrivateKey::random(&mut rng, Algorithm::Ecdsa { curve })?,
        KeyGeneration::Rsa(bits) => PrivateKey::from(RsaKeypair::random(&mut rng, bits)?),
        KeyGeneration::MlDsa(parameters) => PrivateKey::random(&mut rng, parameters.algorithm())?,
    };
    let key = match passphrase {
        Some(passphrase) => key.encrypt(&mut rng, passphrase)?,
        None => key,
    };
    Ok(key.to_openssh(LineEnding::LF)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_ecdsa_and_rsa_keys_in_openssh_format() {
        for (curve, identifier) in [
            (EcdsaCurve::NistP256, "ecdsa-sha2-nistp256"),
            (EcdsaCurve::NistP384, "ecdsa-sha2-nistp384"),
            (EcdsaCurve::NistP521, "ecdsa-sha2-nistp521"),
        ] {
            let generated = generate(KeyGeneration::Ecdsa(curve), None).unwrap();
            let key = describe(&generated, None).unwrap();
            assert_eq!(key.algorithm, identifier);
            assert_eq!(key.public_key.split_whitespace().next(), Some(identifier));
        }
        let generated = generate(KeyGeneration::Rsa(2048), None).unwrap();
        let key = PrivateKey::from_openssh(generated.as_bytes()).unwrap();
        assert_eq!(key.key_data().rsa().unwrap().key_size(), 2048);
    }
}
