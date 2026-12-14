use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    error::Unspecified,
    hkdf,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

#[derive(Debug)]
pub(crate) enum Error {
    Crypto,
    Json(serde_json::Error),
}

impl From<Unspecified> for Error {
    fn from(_: Unspecified) -> Self {
        Self::Crypto
    }
}

pub(crate) type Key = Zeroizing<[u8; 32]>;

pub(crate) fn random<const SIZE: usize>() -> Result<[u8; SIZE], Unspecified> {
    let mut bytes = [0; SIZE];
    SystemRandom::new().fill(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn random_key() -> Result<Zeroizing<Vec<u8>>, Unspecified> {
    let mut key = Zeroizing::new(vec![0; AES_256_GCM.key_len()]);
    SystemRandom::new().fill(&mut key)?;
    Ok(key)
}

pub(crate) fn derive(master: &[u8], purpose: &[u8], scope: &[u8]) -> Result<Key, Unspecified> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, purpose);
    let prk = salt.extract(master);
    let mut key = Zeroizing::new([0; 32]);
    prk.expand(&[scope], &AES_256_GCM)?.fill(key.as_mut())?;
    Ok(key)
}

pub(crate) fn serialize(value: &impl Serialize) -> Result<Zeroizing<Vec<u8>>, Error> {
    serde_json::to_vec(value)
        .map(Zeroizing::new)
        .map_err(Error::Json)
}

pub(crate) fn seal(
    key: &[u8],
    nonce: [u8; 12],
    aad: impl AsRef<[u8]>,
    mut plaintext: Zeroizing<Vec<u8>>,
) -> Result<Vec<u8>, Error> {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key)?).seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut *plaintext,
    )?;
    Ok(std::mem::take(&mut *plaintext))
}

pub(crate) fn seal_framed(
    key: &[u8],
    nonce: [u8; 12],
    aad: impl AsRef<[u8]>,
    plaintext: Zeroizing<Vec<u8>>,
) -> Result<Vec<u8>, Error> {
    let ciphertext = seal(key, nonce, aad, plaintext)?;
    let mut result = Vec::with_capacity(nonce.len() + ciphertext.len());
    result.extend_from_slice(&nonce);
    result.extend_from_slice(&ciphertext);
    Ok(result)
}

fn open<'a>(
    key: &[u8],
    nonce: &[u8],
    aad: impl AsRef<[u8]>,
    encrypted: &'a mut [u8],
) -> Result<&'a mut [u8], Error> {
    Ok(
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key)?).open_in_place(
            Nonce::try_assume_unique_for_key(nonce)?,
            Aad::from(aad),
            encrypted,
        )?,
    )
}

pub(crate) fn open_framed<'a>(
    key: &[u8],
    aad: impl AsRef<[u8]>,
    framed: &'a mut [u8],
) -> Result<&'a mut [u8], Error> {
    let (nonce, encrypted) = framed.split_at_mut_checked(12).ok_or(Error::Crypto)?;
    open(key, nonce, aad, encrypted)
}

pub(crate) fn decode<T: DeserializeOwned>(
    key: &[u8],
    nonce: &[u8],
    aad: impl AsRef<[u8]>,
    encrypted: &mut [u8],
) -> Result<T, Error> {
    serde_json::from_slice(open(key, nonce, aad, encrypted)?).map_err(Error::Json)
}

pub(crate) fn decode_framed<T: DeserializeOwned>(
    key: &[u8],
    aad: impl AsRef<[u8]>,
    framed: &mut [u8],
) -> Result<T, Error> {
    serde_json::from_slice(open_framed(key, aad, framed)?).map_err(Error::Json)
}
