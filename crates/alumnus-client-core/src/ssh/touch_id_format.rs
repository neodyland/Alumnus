use russh::keys::{PublicKey, ssh_key::public::EcdsaPublicKey};

pub(super) const P256_PUBLIC_KEY_LEN: usize = 65;
pub(super) const P256_SIGNATURE_LEN: usize = 64;

pub(super) fn public_key_from_x963(bytes: &[u8]) -> Option<PublicKey> {
    if bytes.len() != P256_PUBLIC_KEY_LEN {
        return None;
    }
    let key = EcdsaPublicKey::from_sec1_bytes(bytes).ok()?;
    matches!(key, EcdsaPublicKey::NistP256(_)).then(|| PublicKey::from(key))
}

pub(super) fn encode_ecdsa_p256_signature(raw_rs: &[u8; P256_SIGNATURE_LEN]) -> Vec<u8> {
    let mut integers = Vec::with_capacity(74);
    for scalar in raw_rs.as_chunks::<32>().0 {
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
    let mut encoded = Vec::with_capacity(4 + 19 + 4 + integers.len());
    ssh_string(&mut encoded, b"ecdsa-sha2-nistp256");
    ssh_string(&mut encoded, &integers);
    encoded
}

pub(super) fn ssh_string(output: &mut Vec<u8>, bytes: &[u8]) {
    output.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    output.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use russh::keys::ssh_key::{
        Signature,
        encoding::{Decode, Decoder},
    };

    #[test]
    fn encodes_p256_public_key_and_signature_for_openssh() {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();

        let public = public_key_from_x963(pair.public_key().as_ref()).unwrap();
        assert_eq!(public.algorithm().as_str(), "ecdsa-sha2-nistp256");

        let message = b"SSH user authentication request";
        let raw = pair.sign(&rng, message).unwrap();
        let raw_bytes: [u8; P256_SIGNATURE_LEN] = raw.as_ref().try_into().unwrap();
        let encoded = encode_ecdsa_p256_signature(&raw_bytes);

        let mut decoder = Decoder::new(encoded.as_slice()).unwrap();
        let signature = Signature::decode(&mut decoder).unwrap();
        assert_eq!(signature.algorithm().as_str(), "ecdsa-sha2-nistp256");

        let mut packet = message.to_vec();
        ssh_string(&mut packet, &encoded);
        assert_eq!(
            &packet[message.len()..message.len() + 4],
            &(encoded.len() as u32).to_be_bytes()
        );
        assert_eq!(&packet[message.len() + 4..], encoded.as_slice());
    }

    #[test]
    fn mpint_encoding_handles_leading_zeros_and_high_bit() {
        let mut raw = [0u8; P256_SIGNATURE_LEN];
        raw[0] = 0x80;
        raw[31] = 0x01;
        raw[63] = 0x7f;

        let encoded = encode_ecdsa_p256_signature(&raw);
        let mut decoder = Decoder::new(encoded.as_slice()).unwrap();
        let signature = Signature::decode(&mut decoder).unwrap();
        let mut payload = signature.as_bytes();

        let r_len = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        assert_eq!(r_len, 33);
        assert_eq!(payload[4], 0x00);
        assert_eq!(payload[5], 0x80);
        payload = &payload[4 + r_len..];

        let s_len = u32::from_be_bytes(payload[..4].try_into().unwrap()) as usize;
        assert_eq!(s_len, 1);
        assert_eq!(payload[4], 0x7f);
        assert_eq!(payload.len(), 5);
    }

    #[test]
    fn rejects_invalid_public_key_points() {
        assert!(public_key_from_x963(&[0u8; 64]).is_none());
        assert!(public_key_from_x963(&[0u8; P256_PUBLIC_KEY_LEN]).is_none());
    }
}
