use zeroize::Zeroizing;

use super::{PROFILE_CREDENTIALS, ProfileRecord, SSH_PASSWORD};
use crate::{
    cloud::REFRESH_TOKEN,
    ssh::{
        agent_forwarding::PREFERENCE, proxy::ProxyLogin, startup_snippet::STARTUP_SNIPPET_APPROVAL,
    },
};

// Only these entries used keyring's set_password. Wrapping keys and vault keys
// used set_secret and must remain byte-for-byte identical.
pub(super) fn applies(category: &str) -> bool {
    cfg!(windows)
        && matches!(
            category,
            PROFILE_CREDENTIALS
                | SSH_PASSWORD
                | PREFERENCE
                | STARTUP_SNIPPET_APPROVAL
                | REFRESH_TOKEN
        )
}

pub(super) fn needs_repair(category: &str, bytes: &[u8]) -> bool {
    // The first SQLite migration copied the Windows UTF-16LE blob verbatim.
    // ASCII JSON in that encoding also passes UTF-8 validation.
    if category == PROFILE_CREDENTIALS {
        return bytes.starts_with(b"{\0");
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    pairs.iter().any(|&[lo, hi]| hi == 0 && lo != 0) || std::str::from_utf8(bytes).is_err()
}

pub(super) fn decode(
    category: &str,
    id: &str,
    bytes: &[u8],
) -> keyring::Result<Zeroizing<Vec<u8>>> {
    let invalid =
        || keyring::Error::Invalid("secret".into(), "Invalid legacy Windows credential".into());
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(invalid());
    }
    let units = pairs.iter().copied().map(u16::from_le_bytes);
    let mut text = Zeroizing::new(String::with_capacity(pairs.len() * 3));
    for ch in char::decode_utf16(units) {
        text.push(ch.map_err(|_| invalid())?);
    }
    if text.contains('\0') {
        return Err(invalid());
    }
    // Validate the original JSON without reserializing it or dropping fields.
    if category == PROFILE_CREDENTIALS {
        if id.starts_with("proxy-") {
            serde_json::from_str::<ProxyLogin>(&text).map_err(|_| invalid())?;
        } else {
            let profile = serde_json::from_str::<ProfileRecord<Zeroizing<String>>>(&text)
                .map_err(|_| invalid())?;
            if profile.username.is_none() && profile.password.is_none() && profile.key.is_none() {
                return Err(invalid());
            }
        }
    }
    Ok(Zeroizing::new(std::mem::take(&mut *text).into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_repair_identifiable_windows_text() {
        let json = r#"{"password":"abc"}"#;
        let wide: Vec<_> = json.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(needs_repair(PROFILE_CREDENTIALS, &wide));
        let decoded = decode(PROFILE_CREDENTIALS, "host", &wide).unwrap();
        assert_eq!(&*decoded, json.as_bytes());
        assert!(!needs_repair(PROFILE_CREDENTIALS, &decoded));
        assert!(!needs_repair(SSH_PASSWORD, "秘密🔑".as_bytes()));
        assert!(decode(SSH_PASSWORD, "password", b"a\0b").is_err());
        assert!(decode(PROFILE_CREDENTIALS, "host", b"{\0}\0").is_err());
    }
}
