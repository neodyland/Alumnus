use std::{
    mem,
    ptr::{self, NonNull},
    slice,
    sync::LazyLock,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ciborium::Value;
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use russh::{
    Signer,
    keys::{
        HashAlg, PublicKey,
        agent::AgentIdentity,
        ssh_key::public::{EcdsaPublicKey, SkEcdsaSha2NistP256},
    },
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_CANCELLED, FreeLibrary, HMODULE, HWND, NTE_USER_CANCELLED},
        Networking::WindowsWebServices::*,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{HRESULT, PCSTR, PCWSTR, s, w},
};
use zeroize::Zeroizing;

#[cfg(feature = "windows-hello")]
use crate::keychain::{KeyEntry, KeyMaterial};
#[cfg(feature = "fido2")]
use russh::keys::{
    PrivateKey,
    ssh_key::{
        LineEnding,
        encoding::{Decode, Decoder, Encode},
        private,
    },
};
#[cfg(feature = "windows-hello")]
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, NTE_INVALID_PARAMETER},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    },
    core::BOOL,
};

const APPLICATION: &str = "alumnus.neody.land";
const LEGACY_APPLICATION: &str = "alumnus.localhost";
const WINDOWS_TIMEOUT_MS: u32 = 60_000;
const MAX_CREDENTIAL_ID: usize = 1024;
const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
const ATTESTED_CREDENTIAL: u8 = 0x40;

#[derive(Clone, Copy)]
enum RelyingParty {
    Alumnus,
    Legacy,
}

impl RelyingParty {
    fn for_application(application: &str) -> Result<Self, Error> {
        match application {
            APPLICATION => Ok(Self::Alumnus),
            LEGACY_APPLICATION => Ok(Self::Legacy),
            _ => Err(Error::InvalidData),
        }
    }

    fn application(self) -> &'static str {
        match self {
            Self::Alumnus => APPLICATION,
            Self::Legacy => LEGACY_APPLICATION,
        }
    }

    fn origin(self) -> String {
        format!("https://{}", self.application())
    }

    fn wide_id(self) -> Vec<u16> {
        self.application().encode_utf16().chain([0]).collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Windows WebAuthn returned error {0:#010x}")]
    Windows(i32),
    #[error("Windows WebAuthn is unavailable for this request")]
    Unavailable,
    #[cfg(feature = "windows-hello")]
    #[error("Windows did not offer a platform passkey provider")]
    PlatformPasskeysUnavailable,
    #[error("The authenticator request was cancelled")]
    Cancelled,
    #[error("The authenticator returned invalid credential data")]
    InvalidData,
    #[cfg(feature = "fido2")]
    #[error("The SSH security key could not be encoded or encrypted")]
    Encoding(#[from] russh::keys::ssh_key::Error),
    #[error(transparent)]
    Send(#[from] russh::SendError),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
}

#[derive(Clone, Copy)]
enum Authenticator {
    #[cfg(feature = "windows-hello")]
    Platform,
    #[cfg(feature = "fido2")]
    Fido2 { verify_user: bool },
}

impl Authenticator {
    fn attachment(self) -> u32 {
        match self {
            #[cfg(feature = "windows-hello")]
            Self::Platform => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
            #[cfg(feature = "fido2")]
            Self::Fido2 { .. } => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_ANY,
        }
    }

    fn verify_user(self) -> bool {
        match self {
            #[cfg(feature = "windows-hello")]
            Self::Platform => true,
            #[cfg(feature = "fido2")]
            Self::Fido2 { verify_user } => verify_user,
        }
    }

    fn verification(self) -> u32 {
        if self.verify_user() {
            WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED
        } else {
            WEBAUTHN_USER_VERIFICATION_REQUIREMENT_PREFERRED
        }
    }
}

// Load webauthn.dll dynamically so binaries still start on Windows editions without it
// (such as Windows Server) and report Error::Unavailable only when WebAuthn is invoked.
struct WebAuthnApi {
    #[cfg(feature = "windows-hello")]
    is_platform_available: unsafe extern "system" fn(*mut BOOL) -> HRESULT,
    get_api_version: unsafe extern "system" fn() -> u32,
    make_credential: unsafe extern "system" fn(
        HWND,
        *const WEBAUTHN_RP_ENTITY_INFORMATION,
        *const WEBAUTHN_USER_ENTITY_INFORMATION,
        *const WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
        *const WEBAUTHN_CLIENT_DATA,
        *const WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
        *mut *mut WEBAUTHN_CREDENTIAL_ATTESTATION,
    ) -> HRESULT,
    get_assertion: unsafe extern "system" fn(
        HWND,
        PCWSTR,
        *const WEBAUTHN_CLIENT_DATA,
        *const WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
        *mut *mut WEBAUTHN_ASSERTION,
    ) -> HRESULT,
    free_attestation: unsafe extern "system" fn(*const WEBAUTHN_CREDENTIAL_ATTESTATION),
    free_assertion: unsafe extern "system" fn(*const WEBAUTHN_ASSERTION),
}

static WEBAUTHN_API: LazyLock<Option<WebAuthnApi>> = LazyLock::new(WebAuthnApi::load);

impl WebAuthnApi {
    fn load() -> Option<Self> {
        let module = unsafe {
            LoadLibraryExW(
                w!("webauthn.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return None;
        }
        let Some(api) = Self::resolve_all(module) else {
            unsafe { FreeLibrary(module) };
            return None;
        };
        Some(api)
    }

    fn resolve_all(module: HMODULE) -> Option<Self> {
        // Every target type matches the Windows WebAuthn C ABI exported by webauthn.dll.
        unsafe {
            Some(Self {
                #[cfg(feature = "windows-hello")]
                is_platform_available: resolve(
                    module,
                    s!("WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable"),
                )?,
                get_api_version: resolve(module, s!("WebAuthNGetApiVersionNumber"))?,
                make_credential: resolve(module, s!("WebAuthNAuthenticatorMakeCredential"))?,
                get_assertion: resolve(module, s!("WebAuthNAuthenticatorGetAssertion"))?,
                free_attestation: resolve(module, s!("WebAuthNFreeCredentialAttestation"))?,
                free_assertion: resolve(module, s!("WebAuthNFreeAssertion"))?,
            })
        }
    }
}

unsafe fn resolve<T: Copy>(module: HMODULE, name: PCSTR) -> Option<T> {
    const { assert!(size_of::<T>() == size_of::<*const ()>()) };
    let proc = unsafe { GetProcAddress(module, name) }?;
    Some(unsafe { mem::transmute_copy(&proc) })
}

fn api() -> Result<&'static WebAuthnApi, Error> {
    WEBAUTHN_API.as_ref().ok_or(Error::Unavailable)
}

#[cfg(feature = "windows-hello")]
fn available() -> Result<bool, Error> {
    let api = api()?;
    let mut available = 0;
    // The OS writes a BOOL to a valid out parameter.
    check(unsafe { (api.is_platform_available)(&mut available) })?;
    Ok(available != 0)
}

#[cfg(feature = "windows-hello")]
fn local_passkeys_disabled() -> bool {
    let mut value = 0u32;
    let mut byte_count = size_of::<u32>() as u32;
    // Older Windows versions may not store this setting. In that case WebAuthn decides availability.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Passkeys"),
            w!("LocalToggleStatus"),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            ptr::from_mut(&mut value).cast(),
            &mut byte_count,
        )
    };
    status == ERROR_SUCCESS && value == 0
}

#[cfg(feature = "windows-hello")]
pub fn generate(window: isize, label: String) -> Result<(KeyEntry, KeyMaterial), Error> {
    let id = Uuid::new_v4();
    let (public, credential) = make_credential(window, &label, id, Authenticator::Platform)?;
    let public = PublicKey::from(public);
    let entry = KeyEntry {
        id,
        label,
        algorithm: crate::keychain::WINDOWS_HELLO_ALGORITHM.into(),
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        public_key: public.to_openssh().map_err(|_| Error::InvalidData)?,
        passphrase_saved: false,
    };
    Ok((
        entry,
        KeyMaterial {
            secret: Zeroizing::new(URL_SAFE_NO_PAD.encode(credential.as_slice())),
            passphrase: None,
        },
    ))
}

#[cfg(feature = "fido2")]
pub fn generate_fido2(
    window: isize,
    label: &str,
    verify_user: bool,
    passphrase: Option<&str>,
) -> Result<Zeroizing<String>, Error> {
    let (public, credential) = make_credential(
        window,
        label,
        Uuid::new_v4(),
        Authenticator::Fido2 { verify_user },
    )?;
    encode_security_key(public, &credential, verify_user, passphrase)
}

#[cfg(feature = "fido2")]
fn encode_security_key(
    public: SkEcdsaSha2NistP256,
    credential: &[u8],
    verify_user: bool,
    passphrase: Option<&str>,
) -> Result<Zeroizing<String>, Error> {
    let flags = USER_PRESENT | if verify_user { USER_VERIFIED } else { 0 };
    // WebAuthn credential IDs can exceed the 255-byte U2F limit in ssh-key's constructor.
    let mut encoded = Zeroizing::new(Vec::new());
    public
        .encode(&mut *encoded)
        .map_err(russh::keys::ssh_key::Error::from)?;
    encoded.push(flags);
    ssh_string(&mut encoded, credential);
    ssh_string(&mut encoded, &[]);
    let key = PrivateKey::from(private::SkEcdsaSha2NistP256::decode(
        &mut Decoder::new(encoded.as_slice()).map_err(russh::keys::ssh_key::Error::from)?,
    )?);
    let key = match passphrase {
        Some(passphrase) => key.encrypt(&mut rand::rng(), passphrase)?,
        None => key,
    };
    Ok(key.to_openssh(LineEnding::LF)?)
}

fn make_credential(
    window: isize,
    label: &str,
    id: Uuid,
    authenticator: Authenticator,
) -> Result<(SkEcdsaSha2NistP256, Zeroizing<Vec<u8>>), Error> {
    let api = api()?;
    let mut user_id = *id.as_bytes();
    let internal_name: Vec<u16> = id.to_string().encode_utf16().chain([0]).collect();
    let display_name: Vec<u16> = label.encode_utf16().chain([0]).collect();
    let relying_party = RelyingParty::Alumnus;
    let rp_id = relying_party.wide_id();
    let rp = WEBAUTHN_RP_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
        pwszId: rp_id.as_ptr(),
        pwszName: w!("Alumnus"),
        ..Default::default()
    };
    let user = WEBAUTHN_USER_ENTITY_INFORMATION {
        dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
        cbId: user_id.len() as u32,
        pbId: user_id.as_mut_ptr(),
        pwszName: internal_name.as_ptr(),
        pwszDisplayName: display_name.as_ptr(),
        ..Default::default()
    };
    let mut algorithm = WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
        dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        lAlg: WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256,
    };
    let parameters = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
        cCredentialParameters: 1,
        pCredentialParameters: &mut algorithm,
    };
    let challenge =
        URL_SAFE_NO_PAD.encode([*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat());
    let mut json = client_json(relying_party, "webauthn.create", &challenge);
    // Discoverable credentials let Windows offer installed passkey providers. Older
    // versions can still create non-discoverable credentials on a physical key.
    let prefer_resident = authenticator.attachment() == WEBAUTHN_AUTHENTICATOR_ATTACHMENT_ANY
        && unsafe { (api.get_api_version)() } >= WEBAUTHN_API_VERSION_3;
    let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
        dwVersion: if prefer_resident {
            WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_4
        } else {
            WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_1
        },
        dwTimeoutMilliseconds: WINDOWS_TIMEOUT_MS,
        dwAuthenticatorAttachment: authenticator.attachment(),
        dwUserVerificationRequirement: authenticator.verification(),
        dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
        bPreferResidentKey: i32::from(prefer_resident),
        ..Default::default()
    };
    let mut result = ptr::null_mut();
    let data = client_data(&mut json);
    // All request buffers remain alive until the synchronous Win32 call returns.
    let status = unsafe {
        (api.make_credential)(
            window as _,
            &rp,
            &user,
            &parameters,
            &data,
            &options,
            &mut result,
        )
    };
    #[cfg(feature = "windows-hello")]
    if matches!(authenticator, Authenticator::Platform) && status == NTE_INVALID_PARAMETER {
        if local_passkeys_disabled() {
            return Err(Error::PlatformPasskeysUnavailable);
        }
        if matches!(available(), Ok(false)) {
            return Err(Error::Unavailable);
        }
    }
    check(status)?;
    let result = Attestation(NonNull::new(result).ok_or(Error::InvalidData)?);
    let data = Zeroizing::new(result.data()?);
    let (public, credential) = parse_attestation(&data, authenticator.verify_user())?;
    if let Some(reported) = result.credential()?
        && reported.as_slice() != credential
    {
        return Err(Error::InvalidData);
    }
    Ok((public, Zeroizing::new(credential.to_vec())))
}

pub struct Key {
    pub public: PublicKey,
    credential: Zeroizing<Vec<u8>>,
    window: isize,
    authenticator: Authenticator,
    relying_party: RelyingParty,
}

impl Key {
    #[cfg(feature = "windows-hello")]
    pub fn new(
        public_key: &str,
        credential: Zeroizing<String>,
        window: isize,
    ) -> Result<Self, Error> {
        let public = PublicKey::from_openssh(public_key).map_err(|_| Error::InvalidData)?;
        let credential = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(credential.as_bytes())
                .map_err(|_| Error::InvalidData)?,
        );
        Self::with_credential(public, credential, window, Authenticator::Platform)
    }

    #[cfg(feature = "fido2")]
    pub(super) fn from_fido2(
        public: PublicKey,
        key: &private::SkEcdsaSha2NistP256,
        window: isize,
    ) -> Result<Self, Error> {
        Self::with_credential(
            public,
            Zeroizing::new(key.key_handle().to_vec()),
            window,
            Authenticator::Fido2 {
                verify_user: key.flags() & USER_VERIFIED != 0,
            },
        )
    }

    fn with_credential(
        public: PublicKey,
        credential: Zeroizing<Vec<u8>>,
        window: isize,
        authenticator: Authenticator,
    ) -> Result<Self, Error> {
        let key = public
            .key_data()
            .sk_ecdsa_p256()
            .ok_or(Error::InvalidData)?;
        let relying_party = RelyingParty::for_application(key.application())?;
        if credential.is_empty() || credential.len() > MAX_CREDENTIAL_ID {
            return Err(Error::InvalidData);
        }
        Ok(Self {
            public,
            credential,
            window,
            authenticator,
            relying_party,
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
        let window = self.window;
        let mut credential = self.credential.clone();
        let authenticator = self.authenticator;
        let relying_party = self.relying_party;
        let point = self
            .public
            .key_data()
            .sk_ecdsa_p256()
            .ok_or(Error::InvalidData)?
            .ec_point();
        let public =
            VerifyingKey::from_sec1_bytes(point.as_bytes()).map_err(|_| Error::InvalidData)?;
        tokio::task::spawn_blocking(move || {
            sign(
                window,
                &mut credential,
                authenticator,
                relying_party,
                &public,
                message,
            )
        })
        .await?
    }
}

fn sign(
    window: isize,
    credential: &mut [u8],
    authenticator: Authenticator,
    relying_party: RelyingParty,
    public: &VerifyingKey,
    mut message: Vec<u8>,
) -> Result<Vec<u8>, Error> {
    let api = api()?;
    let mut allowed = WEBAUTHN_CREDENTIAL_EX {
        dwVersion: WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION,
        cbId: credential.len() as u32,
        pbId: credential.as_mut_ptr(),
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        dwTransports: if authenticator.attachment() == WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM {
            WEBAUTHN_CTAP_TRANSPORT_INTERNAL
        } else {
            0
        },
    };
    let mut item = &raw mut allowed;
    let mut list = WEBAUTHN_CREDENTIAL_LIST {
        cCredentials: 1,
        ppCredentials: &mut item,
    };
    let supports_transports = unsafe { (api.get_api_version)() } >= WEBAUTHN_API_VERSION_2;
    let mut legacy = WEBAUTHN_CREDENTIAL {
        dwVersion: WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
        cbId: allowed.cbId,
        pbId: allowed.pbId,
        pwszCredentialType: allowed.pwszCredentialType,
    };
    let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
        dwVersion: if supports_transports {
            WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_3
        } else {
            WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_1
        },
        dwTimeoutMilliseconds: WINDOWS_TIMEOUT_MS,
        dwAuthenticatorAttachment: authenticator.attachment(),
        dwUserVerificationRequirement: authenticator.verification(),
        CredentialList: if supports_transports {
            WEBAUTHN_CREDENTIALS::default()
        } else {
            WEBAUTHN_CREDENTIALS {
                cCredentials: 1,
                pCredentials: &mut legacy,
            }
        },
        pAllowCredentialList: if supports_transports {
            &mut list
        } else {
            ptr::null_mut()
        },
        ..Default::default()
    };
    let mut json = client_json(
        relying_party,
        "webauthn.get",
        &URL_SAFE_NO_PAD.encode(&message),
    );
    let rp_id = relying_party.wide_id();
    let mut result = ptr::null_mut();
    let data = client_data(&mut json);
    // All request buffers remain alive until the synchronous Win32 call returns.
    check(unsafe {
        (api.get_assertion)(window as _, rp_id.as_ptr(), &data, &options, &mut result)
    })?;
    let result = Assertion(NonNull::new(result).ok_or(Error::InvalidData)?);
    let (data, signature) = result.read(credential)?;
    let signature = webauthn_signature(
        relying_party,
        public,
        &data,
        &signature,
        &json,
        authenticator.verify_user(),
    )?;
    ssh_string(&mut message, &signature);
    Ok(message)
}

fn client_json(relying_party: RelyingParty, kind: &str, challenge: &str) -> Vec<u8> {
    // OpenSSH expects the challenge and origin in this exact field order.
    let origin = relying_party.origin();
    format!(
        r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{origin}","crossOrigin":false}}"#
    )
    .into_bytes()
}

fn client_data(json: &mut [u8]) -> WEBAUTHN_CLIENT_DATA {
    WEBAUTHN_CLIENT_DATA {
        dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
        cbClientDataJSON: json.len() as u32,
        pbClientDataJSON: json.as_mut_ptr(),
        pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
    }
}

fn flags(relying_party: RelyingParty, data: &[u8], verify_user: bool) -> Result<u8, Error> {
    if data.len() < 37
        || &data[..32] != Sha256::digest(relying_party.application()).as_slice()
        || data[32] & USER_PRESENT == 0
        || (verify_user && data[32] & USER_VERIFIED == 0)
    {
        return Err(Error::InvalidData);
    }
    Ok(data[32])
}

fn parse_attestation(
    data: &[u8],
    verify_user: bool,
) -> Result<(SkEcdsaSha2NistP256, &[u8]), Error> {
    if flags(RelyingParty::Alumnus, data, verify_user)? & ATTESTED_CREDENTIAL == 0
        || data.len() < 55
    {
        return Err(Error::InvalidData);
    }
    let count = u16::from_be_bytes([data[53], data[54]]) as usize;
    if !(1..=MAX_CREDENTIAL_ID).contains(&count) {
        return Err(Error::InvalidData);
    }
    let (credential, cose) = data[55..]
        .split_at_checked(count)
        .ok_or(Error::InvalidData)?;
    let cose: Value = ciborium::from_reader(cose).map_err(|_| Error::InvalidData)?;
    let fields = cose.as_map().ok_or(Error::InvalidData)?;
    let field = |id| {
        fields
            .iter()
            .find(|(name, _)| name.as_integer().map(i128::from) == Some(id))
            .map(|(_, value)| value)
            .ok_or(Error::InvalidData)
    };
    for (id, expected) in [(1, 2), (3, -7), (-1, 1)] {
        if field(id)?.as_integer().map(i128::from) != Some(expected) {
            return Err(Error::InvalidData);
        }
    }
    let mut point = [4; 65];
    for (id, destination) in [(-2, 1..33), (-3, 33..65)] {
        let coordinate = field(id)?
            .as_bytes()
            .filter(|bytes| bytes.len() == 32)
            .ok_or(Error::InvalidData)?;
        point[destination].copy_from_slice(coordinate);
    }
    p256::PublicKey::from_sec1_bytes(&point).map_err(|_| Error::InvalidData)?;
    let EcdsaPublicKey::NistP256(point) =
        EcdsaPublicKey::from_sec1_bytes(&point).map_err(|_| Error::InvalidData)?
    else {
        return Err(Error::InvalidData);
    };
    Ok((SkEcdsaSha2NistP256::new(point, APPLICATION), credential))
}

fn webauthn_signature(
    relying_party: RelyingParty,
    public: &VerifyingKey,
    data: &[u8],
    der: &[u8],
    json: &[u8],
    verify_user: bool,
) -> Result<Vec<u8>, Error> {
    let flags = flags(relying_party, data, verify_user)?;
    let extensions = &data[37..];
    if flags & ATTESTED_CREDENTIAL != 0 || (flags & 0x80 != 0) == extensions.is_empty() {
        return Err(Error::InvalidData);
    }
    let signature = Signature::from_der(der).map_err(|_| Error::InvalidData)?;
    let mut signed = data.to_vec();
    signed.extend_from_slice(&Sha256::digest(json));
    public
        .verify(&signed, &signature)
        .map_err(|_| Error::InvalidData)?;
    let mut integers = Vec::new();
    for scalar in signature.to_bytes().as_chunks::<32>().0 {
        let leading_zeros = scalar.iter().take_while(|byte| **byte == 0).count();
        let scalar = &scalar[leading_zeros..];
        if scalar.first().is_some_and(|first| first & 0x80 != 0) {
            integers.extend_from_slice(&((scalar.len() + 1) as u32).to_be_bytes());
            integers.push(0);
            integers.extend_from_slice(scalar);
        } else {
            ssh_string(&mut integers, scalar);
        }
    }
    let mut encoded = Vec::new();
    ssh_string(&mut encoded, b"webauthn-sk-ecdsa-sha2-nistp256@openssh.com");
    ssh_string(&mut encoded, &integers);
    encoded.extend_from_slice(&data[32..37]);
    ssh_string(&mut encoded, relying_party.origin().as_bytes());
    ssh_string(&mut encoded, json);
    ssh_string(&mut encoded, extensions);
    Ok(encoded)
}

fn ssh_string(output: &mut Vec<u8>, bytes: &[u8]) {
    output.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    output.extend_from_slice(bytes);
}

fn check(status: i32) -> Result<(), Error> {
    if status == NTE_USER_CANCELLED || status as u32 == (0x8007_0000 | ERROR_CANCELLED) {
        Err(Error::Cancelled)
    } else if status < 0 {
        Err(Error::Windows(status))
    } else {
        Ok(())
    }
}

struct Attestation(NonNull<WEBAUTHN_CREDENTIAL_ATTESTATION>);

impl Attestation {
    fn data(&self) -> Result<Vec<u8>, Error> {
        let result = unsafe { self.0.as_ref() };
        // Win32 owns the buffer for the lifetime of the attestation.
        if result.cbAuthenticatorData != 0 {
            return unsafe { copy_blob(result.pbAuthenticatorData, result.cbAuthenticatorData) };
        }
        let object = Zeroizing::new(unsafe {
            copy_blob(result.pbAttestationObject, result.cbAttestationObject)?
        });
        let object: Value =
            ciborium::from_reader(object.as_slice()).map_err(|_| Error::InvalidData)?;
        let Value::Map(fields) = object else {
            return Err(Error::InvalidData);
        };
        fields
            .into_iter()
            .find_map(|(name, value)| match value {
                Value::Bytes(data) if name.as_text() == Some("authData") => Some(data),
                _ => None,
            })
            .ok_or(Error::InvalidData)
    }

    fn credential(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let result = unsafe { self.0.as_ref() };
        if result.cbCredentialId == 0 {
            return Ok(None);
        }
        // Win32 owns the buffer for the lifetime of the attestation.
        let credential = unsafe { copy_blob(result.pbCredentialId, result.cbCredentialId)? };
        Ok(Some(Zeroizing::new(credential)))
    }
}

impl Drop for Attestation {
    fn drop(&mut self) {
        // This pointer came from WebAuthNAuthenticatorMakeCredential and is released once.
        if let Some(api) = WEBAUTHN_API.as_ref() {
            unsafe { (api.free_attestation)(self.0.as_ptr()) };
        }
    }
}

struct Assertion(NonNull<WEBAUTHN_ASSERTION>);

impl Assertion {
    fn read(&self, expected: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let result = unsafe { self.0.as_ref() };
        // Win32 owns both buffers for the lifetime of the assertion.
        unsafe {
            if result.Credential.cbId != 0 {
                let actual =
                    Zeroizing::new(copy_blob(result.Credential.pbId, result.Credential.cbId)?);
                if actual.as_slice() != expected {
                    return Err(Error::InvalidData);
                }
            }
            Ok((
                copy_blob(result.pbAuthenticatorData, result.cbAuthenticatorData)?,
                copy_blob(result.pbSignature, result.cbSignature)?,
            ))
        }
    }
}

impl Drop for Assertion {
    fn drop(&mut self) {
        // This pointer came from WebAuthNAuthenticatorGetAssertion and is released once.
        if let Some(api) = WEBAUTHN_API.as_ref() {
            unsafe { (api.free_assertion)(self.0.as_ptr()) };
        }
    }
}

unsafe fn copy_blob(data: *const u8, count: u32) -> Result<Vec<u8>, Error> {
    if count == 0 || data.is_null() || count > 64 * 1024 {
        return Err(Error::InvalidData);
    }
    // The caller supplies a valid buffer from Win32, whose length was checked above.
    Ok(unsafe { slice::from_raw_parts(data, count as usize) }.to_vec())
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::{SigningKey, signature::Signer as _};

    use super::*;

    fn read_string<'a>(input: &mut &'a [u8]) -> &'a [u8] {
        let (length, rest) = input.split_at(4);
        let (value, remaining) =
            rest.split_at(u32::from_be_bytes(length.try_into().unwrap()) as usize);
        *input = remaining;
        value
    }

    fn attestation(key: &SigningKey, credential: &[u8], flags: u8) -> Vec<u8> {
        let point = key.verifying_key().to_sec1_point(false);
        let mut attestation = Sha256::digest(APPLICATION).to_vec();
        attestation.push(flags | ATTESTED_CREDENTIAL);
        attestation.extend_from_slice(&[0; 20]);
        attestation.extend_from_slice(&(credential.len() as u16).to_be_bytes());
        attestation.extend_from_slice(credential);
        let fields = Value::Map(vec![
            (Value::Integer(1.into()), Value::Integer(2.into())),
            (Value::Integer(3.into()), Value::Integer((-7).into())),
            (Value::Integer((-1).into()), Value::Integer(1.into())),
            (
                Value::Integer((-2).into()),
                Value::Bytes(point.x().unwrap().to_vec()),
            ),
            (
                Value::Integer((-3).into()),
                Value::Bytes(point.y().unwrap().to_vec()),
            ),
        ]);
        ciborium::into_writer(&fields, &mut attestation).unwrap();
        attestation
    }

    #[test]
    fn converts_a_platform_credential_and_encodes_its_ssh_assertion() {
        let key = SigningKey::from_slice(&[42; 32]).unwrap();
        let point = key.verifying_key().to_sec1_point(false);
        let credential = b"test credential";
        let data = attestation(&key, credential, 0x1d);
        let (security_key, actual) = parse_attestation(&data, true).unwrap();
        assert_eq!(actual, credential);
        let public = PublicKey::from(security_key.clone());
        assert_eq!(
            public.algorithm().as_str(),
            "sk-ecdsa-sha2-nistp256@openssh.com"
        );
        assert_eq!(security_key.ec_point().as_bytes(), point.as_bytes());
        assert_eq!(security_key.application(), APPLICATION);

        let mut assertion = Sha256::digest(APPLICATION).to_vec();
        assertion.extend_from_slice(&[0x1d, 0, 0, 0, 9]);
        let json = client_json(
            RelyingParty::Alumnus,
            "webauthn.get",
            &URL_SAFE_NO_PAD.encode(b"SSH user authentication request"),
        );
        let mut signed = assertion.clone();
        signed.extend_from_slice(&Sha256::digest(&json));
        let signature: Signature = key.sign(&signed);
        let encoding = webauthn_signature(
            RelyingParty::Alumnus,
            key.verifying_key(),
            &assertion,
            signature.to_der().as_bytes(),
            &json,
            true,
        )
        .unwrap();
        let mut encoding = encoding.as_slice();
        assert_eq!(
            read_string(&mut encoding),
            b"webauthn-sk-ecdsa-sha2-nistp256@openssh.com"
        );
        let mut integers = read_string(&mut encoding);
        for scalar in signature.to_bytes().as_chunks::<32>().0 {
            let integer = read_string(&mut integers);
            assert_eq!(integer[0] & 0x80, 0);
            let scalar = scalar.iter().copied().skip_while(|byte| *byte == 0);
            assert!(
                integer
                    .iter()
                    .copied()
                    .skip_while(|byte| *byte == 0)
                    .eq(scalar)
            );
        }
        assert!(integers.is_empty());
        assert_eq!(encoding[..5], assertion[32..37]);
        encoding = &encoding[5..];
        assert_eq!(read_string(&mut encoding), b"https://alumnus.neody.land");
        assert_eq!(read_string(&mut encoding), json);
        assert!(read_string(&mut encoding).is_empty());
        assert!(encoding.is_empty());

        assertion[32] = 0x01;
        assert!(matches!(
            webauthn_signature(
                RelyingParty::Alumnus,
                key.verifying_key(),
                &assertion,
                signature.to_der().as_bytes(),
                &json,
                true
            ),
            Err(Error::InvalidData)
        ));
    }

    #[cfg(feature = "fido2")]
    #[test]
    fn native_credentials_survive_keychain_save_and_reload() {
        use crate::keychain::{KeyUpdate, prepare_update};

        let key = SigningKey::from_slice(&[42; 32]).unwrap();
        for (original, flags, verify_user) in [
            (vec![1; 64], USER_PRESENT, false),
            (vec![2; 512], 0x1d, true),
        ] {
            let data = attestation(&key, &original, flags);
            let (public, credential) = parse_attestation(&data, verify_user).unwrap();
            let passphrase = Zeroizing::new("test-passphrase".to_owned());
            let secret =
                encode_security_key(public, credential, verify_user, Some(&passphrase)).unwrap();
            let (entry, material) = prepare_update(
                Uuid::new_v4(),
                KeyUpdate {
                    existing: None,
                    label: "Test security key".into(),
                    secret: Some(secret),
                    passphrase: Some(passphrase),
                    remember_passphrase: true,
                    comment: None,
                },
                None,
            )
            .unwrap();
            let decoded = russh::keys::decode_secret_key(
                &material.secret,
                material.passphrase.as_deref().map(String::as_str),
            )
            .unwrap();
            let public = PublicKey::from_openssh(&entry.public_key).unwrap();
            let signer =
                Key::from_fido2(public, decoded.key_data().sk_ecdsa_p256().unwrap(), 0).unwrap();
            assert_eq!(signer.credential.as_slice(), original);
            assert_eq!(signer.authenticator.verify_user(), verify_user);
        }
    }

    #[test]
    #[cfg(feature = "windows-hello")]
    fn legacy_public_keys_keep_their_relying_party() {
        let signing = SigningKey::from_slice(&[42; 32]).unwrap();
        let data = attestation(&signing, b"credential", USER_PRESENT);
        let (key, _) = parse_attestation(&data, false).unwrap();
        let signer_for = |application| {
            let public = SkEcdsaSha2NistP256::new(*key.ec_point(), application);
            Key::with_credential(
                PublicKey::from(public),
                Zeroizing::new(b"credential".to_vec()),
                0,
                Authenticator::Platform,
            )
        };
        let signer = signer_for("alumnus.localhost").unwrap();
        let mut assertion = Sha256::digest(LEGACY_APPLICATION).to_vec();
        assertion.extend_from_slice(&[USER_PRESENT, 0, 0, 0, 9]);
        assert!(flags(signer.relying_party, &assertion, false).is_ok());
        assert!(flags(RelyingParty::Alumnus, &assertion, false).is_err());
        assert!(signer_for("example.test").is_err());
        let json: serde_json::Value = serde_json::from_slice(&client_json(
            signer.relying_party,
            "webauthn.get",
            "challenge",
        ))
        .unwrap();
        assert_eq!(json["origin"], "https://alumnus.localhost");
    }
}
