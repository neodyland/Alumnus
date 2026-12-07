use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const RETENTION: Duration = Duration::from_secs(90 * 24 * 60 * 60);

pub struct CursorCodec {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    pub generation: Uuid,
}

#[derive(Deserialize, Serialize)]
struct Claims {
    account: i64,
    generation: Uuid,
    position: i64,
    exp: u64,
}

impl CursorCodec {
    pub fn new(secret: &[u8], generation: Uuid) -> jsonwebtoken::errors::Result<Self> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        validation.validate_aud = false;
        Ok(Self {
            encoding: EncodingKey::from_secret(secret)?,
            decoding: DecodingKey::from_secret(secret)?,
            validation,
            generation,
        })
    }

    pub fn issue(&self, account: i64, position: i64) -> jsonwebtoken::errors::Result<String> {
        let claims = Claims {
            account,
            generation: self.generation,
            position,
            exp: jsonwebtoken::get_current_timestamp() + RETENTION.as_secs(),
        };
        encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
    }

    pub fn position(&self, token: &str, account: i64, floor: i64, tip: i64) -> Option<i64> {
        if token.len() > 1024 {
            return None;
        }
        let claims = decode::<Claims>(token, &self.decoding, &self.validation)
            .ok()?
            .claims;
        (claims.account == account
            && claims.generation == self.generation
            && (floor..=tip).contains(&claims.position))
        .then_some(claims.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_is_bound_to_account_retained_history_and_generation() {
        let secret = [42; 32];
        let codec = CursorCodec::new(&secret, Uuid::new_v4()).unwrap();
        let token = codec.issue(10, 5).unwrap();
        assert_eq!(codec.position(&token, 10, 4, 7), Some(5));
        assert_eq!(codec.position(&token, 11, 4, 7), None);
        assert_eq!(codec.position(&token, 10, 6, 7), None);
        let restored = CursorCodec::new(&secret, Uuid::new_v4()).unwrap();
        assert_eq!(restored.position(&token, 10, 4, 7), None);
    }
}
