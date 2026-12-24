use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use russh::{
    Signer,
    keys::{HashAlg, PublicKey, agent::AgentIdentity, ssh_key::public::EcdsaPublicKey},
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::touch_id_format::{
    P256_PUBLIC_KEY_LEN, P256_SIGNATURE_LEN, encode_ecdsa_p256_signature, public_key_from_x963,
    ssh_string,
};
use crate::keychain::{KeyEntry, KeyMaterial};

const MAX_BLOB_SIZE: usize = 64 * 1024;
const GENERATE_BLOB_CAPACITY: usize = 8 * 1024;

const STATUS_OK: i32 = 0;
const STATUS_UNAVAILABLE: i32 = 1;
const STATUS_CANCELLED: i32 = 2;
const STATUS_INVALID_DATA: i32 = 3;

unsafe extern "C" {
    fn alumnus_touch_id_generate(
        reason_ptr: *const u8,
        reason_len: usize,
        out_public_key: *mut u8,
        out_public_key_cap: usize,
        out_blob: *mut u8,
        out_blob_cap: usize,
        out_blob_len: *mut usize,
    ) -> i32;

    fn alumnus_touch_id_sign(
        blob_ptr: *const u8,
        blob_len: usize,
        message_ptr: *const u8,
        message_len: usize,
        reason_ptr: *const u8,
        reason_len: usize,
        out_signature: *mut u8,
        out_signature_cap: usize,
    ) -> i32;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Touch ID is unavailable on this Mac")]
    Unavailable,
    #[error("The Touch ID request was cancelled")]
    Cancelled,
    #[error("Touch ID returned invalid key data")]
    InvalidData,
    #[error("Touch ID could not complete the request")]
    Failed,
    #[error(transparent)]
    Send(#[from] russh::SendError),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
}

fn check_status(status: i32) -> Result<(), Error> {
    match status {
        STATUS_OK => Ok(()),
        STATUS_UNAVAILABLE => Err(Error::Unavailable),
        STATUS_CANCELLED => Err(Error::Cancelled),
        STATUS_INVALID_DATA => Err(Error::InvalidData),
        _ => Err(Error::Failed),
    }
}

pub fn generate(label: String, reason: &str) -> Result<(KeyEntry, KeyMaterial), Error> {
    let mut public_key_bytes = [0u8; P256_PUBLIC_KEY_LEN];
    let mut blob = Zeroizing::new(vec![0u8; GENERATE_BLOB_CAPACITY]);
    let mut blob_len = 0usize;

    let status = unsafe {
        alumnus_touch_id_generate(
            reason.as_ptr(),
            reason.len(),
            public_key_bytes.as_mut_ptr(),
            public_key_bytes.len(),
            blob.as_mut_ptr(),
            blob.len(),
            &mut blob_len,
        )
    };
    check_status(status)?;
    if blob_len == 0 || blob_len > blob.len() {
        return Err(Error::InvalidData);
    }

    let public = public_key_from_x963(&public_key_bytes).ok_or(Error::InvalidData)?;
    let entry = KeyEntry {
        id: Uuid::new_v4(),
        label,
        algorithm: crate::keychain::TOUCH_ID_ALGORITHM.into(),
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        public_key: public.to_openssh().map_err(|_| Error::InvalidData)?,
        passphrase_saved: false,
    };
    Ok((
        entry,
        KeyMaterial {
            secret: Zeroizing::new(URL_SAFE_NO_PAD.encode(&blob[..blob_len])),
            passphrase: None,
        },
    ))
}

pub struct Key {
    pub public: PublicKey,
    blob: Zeroizing<Vec<u8>>,
    reason: String,
}

impl Key {
    pub fn new(public_key: &str, blob: Zeroizing<String>, reason: String) -> Result<Self, Error> {
        let public = PublicKey::from_openssh(public_key).map_err(|_| Error::InvalidData)?;
        if !matches!(public.key_data().ecdsa(), Some(EcdsaPublicKey::NistP256(_))) {
            return Err(Error::InvalidData);
        }
        let blob = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(blob.as_bytes())
                .map_err(|_| Error::InvalidData)?,
        );
        if blob.is_empty() || blob.len() > MAX_BLOB_SIZE {
            return Err(Error::InvalidData);
        }
        Ok(Self {
            public,
            blob,
            reason,
        })
    }
}

impl Signer for Key {
    type Error = Error;

    async fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        _: Option<HashAlg>,
        message: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        let blob = self.blob.clone();
        let reason = self.reason.clone();
        tokio::task::spawn_blocking(move || sign(&blob, &reason, message)).await?
    }
}

fn sign(blob: &[u8], reason: &str, mut message: Vec<u8>) -> Result<Vec<u8>, Error> {
    let mut raw_signature = [0u8; P256_SIGNATURE_LEN];
    let status = unsafe {
        alumnus_touch_id_sign(
            blob.as_ptr(),
            blob.len(),
            message.as_ptr(),
            message.len(),
            reason.as_ptr(),
            reason.len(),
            raw_signature.as_mut_ptr(),
            raw_signature.len(),
        )
    };
    check_status(status)?;
    let signature = encode_ecdsa_p256_signature(&raw_signature);
    ssh_string(&mut message, &signature);
    Ok(message)
}
