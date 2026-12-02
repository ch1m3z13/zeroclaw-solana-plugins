use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use rand::{rngs::OsRng, RngCore};
use serde::Serialize;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroclaw_solana_core::network::SolanaNetwork;

use crate::{
    auth::Identity,
    config::validate_frontend_origin,
    error::ApiError,
    model::ApprovalStatus,
    store::{audit, lock, member, Store},
};

#[derive(Debug, Serialize, FromRow)]
pub struct WalletChallenge {
    pub id: Uuid,
    pub address: String,
    pub network: String,
    pub message: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct VerifiedWallet {
    pub id: Uuid,
    pub address: String,
    pub network: String,
    pub is_default: bool,
    pub verified_at: DateTime<Utc>,
}

impl Store {
    pub async fn create_wallet_challenge(
        &self,
        identity: &Identity,
        origin: &str,
        merchant: Uuid,
        address: &str,
    ) -> Result<WalletChallenge, ApiError> {
        self.create_wallet_challenge_on_network(
            identity,
            origin,
            SolanaNetwork::Devnet,
            merchant,
            address,
        )
        .await
    }

    pub async fn create_wallet_challenge_on_network(
        &self,
        identity: &Identity,
        origin: &str,
        network: SolanaNetwork,
        merchant: Uuid,
        address: &str,
    ) -> Result<WalletChallenge, ApiError> {
        let origin = frontend_origin(origin)?;
        wallet_key(address)?;
        let (mut tx, user) = self.transaction(identity, Some(merchant), false).await?;
        member(&mut tx, merchant, user).await?.require_owner()?;
        let current = lock(&mut tx, merchant).await?;
        if current.status == ApprovalStatus::Suspended {
            return Err(ApiError::forbidden());
        }

        let issued_at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let expires_at = issued_at + Duration::minutes(5);
        let id = Uuid::new_v4();
        let message = challenge_message(
            id, merchant, user, address, &origin, network, issued_at, expires_at,
        );
        sqlx::query(
            "UPDATE wallet_challenges SET consumed_at=now() \
             WHERE merchant_id=$1 AND consumed_at IS NULL",
        )
        .bind(merchant)
        .execute(&mut *tx)
        .await?;
        let challenge = sqlx::query_as::<_, WalletChallenge>(
            "INSERT INTO wallet_challenges \
             (id,merchant_id,created_by,address,network,origin,message,issued_at,expires_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
             RETURNING id,address,network,message,expires_at",
        )
        .bind(id)
        .bind(merchant)
        .bind(user)
        .bind(address)
        .bind(network.as_str())
        .bind(&origin)
        .bind(message)
        .bind(issued_at)
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await?;
        audit(
            &mut tx,
            merchant,
            user,
            "wallet.challenge_created",
            json!({"challenge_id":id,"address":address,"network":network.as_str()}),
        )
        .await?;
        tx.commit().await?;
        Ok(challenge)
    }

    pub async fn verify_wallet(
        &self,
        identity: &Identity,
        origin: &str,
        merchant: Uuid,
        challenge_id: Uuid,
        signature: &str,
    ) -> Result<VerifiedWallet, ApiError> {
        self.verify_wallet_on_network(
            identity,
            origin,
            SolanaNetwork::Devnet,
            merchant,
            challenge_id,
            signature,
        )
        .await
    }

    pub async fn verify_wallet_on_network(
        &self,
        identity: &Identity,
        origin: &str,
        network: SolanaNetwork,
        merchant: Uuid,
        challenge_id: Uuid,
        signature: &str,
    ) -> Result<VerifiedWallet, ApiError> {
        let origin = frontend_origin(origin)?;
        let (mut tx, user) = self.transaction(identity, Some(merchant), false).await?;
        member(&mut tx, merchant, user).await?.require_owner()?;
        let current = lock(&mut tx, merchant).await?;
        if current.status == ApprovalStatus::Suspended {
            return Err(ApiError::forbidden());
        }

        // Filter by caller as well as tenant: even another owner cannot use this proof.
        let (address, message, usable): (String, String, bool) = sqlx::query_as(
            "SELECT address,message,consumed_at IS NULL AND expires_at>clock_timestamp() \
             FROM wallet_challenges \
             WHERE id=$1 AND merchant_id=$2 AND created_by=$3 AND origin=$4 AND network=$5 \
             FOR UPDATE",
        )
        .bind(challenge_id)
        .bind(merchant)
        .bind(user)
        .bind(&origin)
        .bind(network.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(ApiError::not_found)?;
        if !usable {
            return Err(ApiError::conflict(
                "Wallet challenge expired or already consumed",
            ));
        }
        verify_proof(&address, &message, signature)?;

        // Use the database's wall clock, not transaction-start now(), after lock waits
        // and signature verification. All later writes roll back if anything fails.
        let consumed = sqlx::query(
            "UPDATE wallet_challenges SET consumed_at=clock_timestamp() \
             WHERE id=$1 AND merchant_id=$2 AND created_by=$3 \
             AND consumed_at IS NULL AND expires_at>clock_timestamp()",
        )
        .bind(challenge_id)
        .bind(merchant)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        if consumed.rows_affected() != 1 {
            return Err(ApiError::conflict(
                "Wallet challenge expired or already consumed",
            ));
        }
        sqlx::query(
            "UPDATE receiving_wallets SET is_default=false \
             WHERE merchant_id=$1 AND network=$2 AND is_default",
        )
        .bind(merchant)
        .bind(network.as_str())
        .execute(&mut *tx)
        .await?;
        let wallet = sqlx::query_as::<_, VerifiedWallet>(
            "INSERT INTO receiving_wallets \
             (id,merchant_id,created_by,address,network,verified_at,is_default) \
             VALUES ($1,$2,$3,$4,$5,clock_timestamp(),true) \
             ON CONFLICT (merchant_id,network,address) DO UPDATE \
             SET verified_at=clock_timestamp(),is_default=true \
             RETURNING id,address,network,is_default,verified_at",
        )
        .bind(Uuid::new_v4())
        .bind(merchant)
        .bind(user)
        .bind(&address)
        .bind(network.as_str())
        .fetch_one(&mut *tx)
        .await?;
        audit(
            &mut tx,
            merchant,
            user,
            "wallet.verified",
            json!({"challenge_id":challenge_id,"wallet_id":wallet.id,
                "address":address,"network":network.as_str()}),
        )
        .await?;
        tx.commit().await?;
        Ok(wallet)
    }

    pub async fn wallets(
        &self,
        identity: &Identity,
        merchant: Uuid,
        after: Option<Uuid>,
    ) -> Result<Vec<VerifiedWallet>, ApiError> {
        self.wallets_on_network(identity, SolanaNetwork::Devnet, merchant, after)
            .await
    }

    pub async fn wallets_on_network(
        &self,
        identity: &Identity,
        network: SolanaNetwork,
        merchant: Uuid,
        after: Option<Uuid>,
    ) -> Result<Vec<VerifiedWallet>, ApiError> {
        let (mut tx, user) = self.transaction(identity, Some(merchant), false).await?;
        member(&mut tx, merchant, user).await?;
        let wallets = sqlx::query_as::<_, VerifiedWallet>(
            "SELECT id,address,network,is_default,verified_at FROM receiving_wallets \
             WHERE merchant_id=$1 AND network=$2 AND ($3::uuid IS NULL OR id>$3) ORDER BY id LIMIT 100",
        )
        .bind(merchant)
        .bind(network.as_str())
        .bind(after)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(wallets)
    }
}

fn frontend_origin(origin: &str) -> Result<String, ApiError> {
    let canonical = validate_frontend_origin(origin)
        .map_err(|_| ApiError::invalid("Invalid frontend origin"))?;
    if canonical.len() > 512 {
        return Err(ApiError::invalid("Invalid payment origin"));
    }
    Ok(canonical)
}

fn wallet_key(address: &str) -> Result<VerifyingKey, ApiError> {
    let invalid = || ApiError::invalid("A canonical on-curve Ed25519 Solana address is required");
    let bytes = decode_base58::<32>(address, 32, 44).ok_or_else(invalid)?;
    let key = VerifyingKey::from_bytes(&bytes).map_err(|_| invalid())?;
    if key.is_weak() {
        return Err(invalid());
    }
    Ok(key)
}

fn decode_base58<const N: usize>(value: &str, min: usize, max: usize) -> Option<[u8; N]> {
    // Bound input before decoding; fixed buffers also bound decoded allocations.
    if !(min..=max).contains(&value.len()) {
        return None;
    }
    let mut bytes = [0u8; N];
    let len = bs58::decode(value).onto(&mut bytes[..]).ok()?;
    if len != N || bs58::encode(bytes).into_string() != value {
        return None;
    }
    Some(bytes)
}

fn verify_proof(address: &str, message: &str, signature: &str) -> Result<(), ApiError> {
    let key = wallet_key(address)?;
    let invalid = || ApiError::invalid("Invalid wallet signature");
    let bytes = decode_base58::<64>(signature, 64, 88).ok_or_else(invalid)?;
    key.verify_strict(message.as_bytes(), &Signature::from_bytes(&bytes))
        .map_err(|_| invalid())
}

fn challenge_message(
    id: Uuid,
    merchant: Uuid,
    user: Uuid,
    address: &str,
    origin: &str,
    network: SolanaNetwork,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> String {
    let mut nonce = [0u8; 32];
    OsRng.fill_bytes(&mut nonce);
    format!(
        "Solana Payments receiving wallet proof\n\
         Sign this literal UTF-8 message to prove control of your receiving wallet.\n\
         This is NOT a transaction and does not authorize any transfer of funds.\n\n\
         Application: Solana Payments\n\
         Origin: {origin}\n\
         Merchant: {merchant}\n\
         User: {user}\n\
         Wallet: {address}\n\
         Network: {network}\n\
         Challenge: {id}\n\
         Nonce: {}\n\
         Issued at: {}\n\
         Expires at: {}",
        URL_SAFE_NO_PAD.encode(nonce),
        issued_at.to_rfc3339(),
        expires_at.to_rfc3339(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn address(key: &SigningKey) -> String {
        bs58::encode(key.verifying_key().to_bytes()).into_string()
    }

    fn sign(key: &SigningKey, message: &str) -> String {
        bs58::encode(key.sign(message.as_bytes()).to_bytes()).into_string()
    }

    #[test]
    fn literal_message_proof_binds_every_context_field() {
        let key = key(7);
        let address = address(&key);
        let issued_at = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let expires_at = issued_at + Duration::minutes(5);
        let id = Uuid::new_v4();
        let merchant = Uuid::new_v4();
        let user = Uuid::new_v4();
        let origin = "https://pay.example";
        let message = challenge_message(
            id,
            merchant,
            user,
            &address,
            origin,
            SolanaNetwork::Devnet,
            issued_at,
            expires_at,
        );
        assert!(message.len() <= 4096);
        assert!(message.contains("NOT a transaction"));
        let signature = sign(&key, &message);
        verify_proof(&address, &message, &signature).unwrap();
        for field in [
            "Solana Payments".to_owned(),
            origin.to_owned(),
            merchant.to_string(),
            user.to_string(),
            address.clone(),
            SolanaNetwork::Devnet.to_string(),
            id.to_string(),
            issued_at.to_rfc3339(),
            expires_at.to_rfc3339(),
        ] {
            assert!(message.contains(&field));
            let tampered = message.replace(&field, "changed");
            assert!(verify_proof(&address, &tampered, &signature).is_err());
        }
        let nonce = message
            .lines()
            .find_map(|line| line.strip_prefix("Nonce: "))
            .unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(nonce).unwrap().len(), 32);
        assert!(verify_proof(&address, &message.replace(nonce, "changed"), &signature).is_err());
        let another = challenge_message(
            id,
            merchant,
            user,
            &address,
            origin,
            SolanaNetwork::Devnet,
            issued_at,
            expires_at,
        );
        assert_ne!(message, another);
        assert!(verify_proof(&address, &another, &signature).is_err());
        assert!(verify_proof(&address, &message, &sign(&self::key(8), &message)).is_err());
    }

    #[test]
    fn malformed_and_weak_addresses_are_rejected() {
        let good = address(&key(7));
        wallet_key(&good).unwrap();
        for bad in [
            String::new(),
            "0".repeat(44),
            "1".repeat(31),
            "1".repeat(45),
            "1".repeat(10_000),
            format!(" {good}"),
            format!("1{good}"),
            bs58::encode([0u8; 32]).into_string(),
        ] {
            assert!(wallet_key(&bad).is_err());
        }
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(wallet_key(&bs58::encode(identity).into_string()).is_err());
        // Find a deterministically encoded off-curve point without external fixtures.
        let off_curve = (0u8..=255)
            .map(|byte| [byte; 32])
            .find(|bytes| VerifyingKey::from_bytes(bytes).is_err())
            .unwrap();
        assert!(wallet_key(&bs58::encode(off_curve).into_string()).is_err());
    }

    #[test]
    fn malformed_and_non_strict_signatures_are_rejected() {
        let key = key(7);
        let address = address(&key);
        let message = "literal message";
        let valid = sign(&key, message);
        for bad in [
            String::new(),
            "0".repeat(88),
            "1".repeat(63),
            "1".repeat(89),
            "1".repeat(10_000),
            format!(" {valid}"),
            format!("1{valid}"),
            bs58::encode([0u8; 64]).into_string(),
        ] {
            assert!(verify_proof(&address, message, &bad).is_err());
        }
        let mut noncanonical = key.sign(message.as_bytes()).to_bytes();
        noncanonical[32..].fill(255);
        assert!(
            verify_proof(&address, message, &bs58::encode(noncanonical).into_string()).is_err()
        );
        let mut weak_r = key.sign(message.as_bytes()).to_bytes();
        weak_r[..32].fill(0);
        weak_r[0] = 1;
        assert!(verify_proof(&address, message, &bs58::encode(weak_r).into_string()).is_err());
    }
}
