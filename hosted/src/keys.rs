use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::ApiError;

// Deliberately no Debug/Serialize: only the issuance response may expose a token.
pub struct NewKey {
    pub token: String,
    pub hash: String,
}

pub fn issue(merchant_id: Uuid) -> NewKey {
    let mut secret = [0u8; 32];
    OsRng.fill_bytes(&mut secret);
    let token = format!("spk_{merchant_id}_{}", URL_SAFE_NO_PAD.encode(secret));
    let hash = token_hash(&token);
    NewKey { token, hash }
}

pub fn parse(token: &str) -> Result<(Uuid, String), ApiError> {
    let rest = token
        .strip_prefix("spk_")
        .ok_or_else(ApiError::unauthorized)?;
    let (merchant, secret) = rest.split_once('_').ok_or_else(ApiError::unauthorized)?;
    let merchant = Uuid::parse_str(merchant).map_err(|_| ApiError::unauthorized())?;
    let bytes = URL_SAFE_NO_PAD
        .decode(secret)
        .map_err(|_| ApiError::unauthorized())?;
    if bytes.len() != 32 || URL_SAFE_NO_PAD.encode(&bytes) != secret {
        return Err(ApiError::unauthorized());
    }
    Ok((merchant, token_hash(token)))
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_random_secrets_and_hash_the_tenant_binding() {
        let merchant = Uuid::new_v4();
        let first = issue(merchant);
        let second = issue(merchant);
        assert_ne!(first.token, second.token);
        assert_ne!(first.hash, second.hash);
        assert_eq!(parse(&first.token).unwrap(), (merchant, first.hash.clone()));
        let changed = first
            .token
            .replace(&merchant.to_string(), &Uuid::new_v4().to_string());
        assert_ne!(parse(&changed).unwrap().1, first.hash);
        assert_eq!(first.hash.len(), 64);
    }

    #[test]
    fn malformed_keys_are_rejected() {
        for token in [
            "",
            "spk_",
            "spk_bad_abc",
            "spk_00000000-0000-0000-0000-000000000000_abc",
        ] {
            assert!(parse(token).is_err());
        }
    }
}
