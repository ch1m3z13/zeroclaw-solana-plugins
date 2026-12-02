use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Duration, Utc};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction};
use std::str::FromStr;
use uuid::Uuid;
use zeroclaw_solana_core::{
    amount::{ExactAmount, USDC_DECIMALS},
    network::SolanaNetwork,
};

use crate::{
    auth::Identity,
    config::validate_frontend_origin,
    error::ApiError,
    keys,
    model::{ApprovalStatus, KeyScope, Merchant, Role},
    store::{audit, context, lock, member, Store},
};

const DEVNET_WARNING: &str = "DEVNET TEST ONLY: manually switch your wallet to devnet. Tokens have no financial value. Settlement is updated by the separate worker from finalized devnet transactions.";
const MAINNET_WARNING: &str = "MAINNET: this invoice requests real USDC with financial value. Verify the amount, recipient, and Solana mainnet network in your wallet before approving. Settlement is updated by the separate worker from finalized mainnet transactions.";

// Never derive Debug: the API-key variant contains credentials.
pub enum InvoiceActor<'a> {
    User(&'a Identity, Uuid),
    ApiKey(&'a str),
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct InvoiceInput {
    pub amount: String,
    pub description: Option<String>,
    pub external_id: Option<String>,
}

pub struct InvoiceCreation {
    pub invoice: Invoice,
    pub created: bool,
}

// No Debug: checkout_url contains a read-only bearer capability.
#[derive(Serialize)]
pub struct Invoice {
    pub id: Uuid,
    pub merchant_id: Uuid,
    pub wallet_id: Uuid,
    pub recipient: String,
    pub network: String,
    pub mint: String,
    pub decimals: i16,
    pub amount_base_units: String,
    pub amount: String,
    pub reference: String,
    pub description: Option<String>,
    pub external_id: Option<String>,
    pub status: String,
    pub payment_receipt: Option<Value>,
    pub payment_review_required: bool,
    pub policy: Value,
    pub checkout_url: String,
    pub solana_pay_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub test_mode: bool,
    /// Feature availability, not worker health or proof of payment.
    pub settlement_verification_enabled: bool,
    pub warning: &'static str,
}

#[derive(Serialize)]
pub struct PublicCheckout {
    pub merchant_name: String,
    pub recipient: String,
    pub network: String,
    pub mint: String,
    pub decimals: i16,
    pub amount_base_units: String,
    pub amount: String,
    pub reference: String,
    pub description: Option<String>,
    pub status: String,
    pub payment_receipt: Option<Value>,
    pub payment_review_required: bool,
    pub expires_at: DateTime<Utc>,
    pub solana_pay_url: Option<String>,
    pub test_mode: bool,
    /// Feature availability, not worker health or proof of payment.
    pub settlement_verification_enabled: bool,
    pub warning: &'static str,
}

// Deliberately neither Debug nor Serialize: the persisted capability is exposed
// only as part of the authenticated checkout URL, never as a raw record.
#[derive(FromRow)]
struct InvoiceRecord {
    id: Uuid,
    merchant_id: Uuid,
    wallet_id: Uuid,
    merchant_name: String,
    recipient: String,
    network: String,
    mint: String,
    decimals: i16,
    amount_base_units: String,
    reference: String,
    description: Option<String>,
    external_id: Option<String>,
    status: String,
    payment_receipt: Option<Value>,
    payment_review_required: bool,
    policy: Value,
    checkout_origin: String,
    checkout_token: String,
    request_hash: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    expired: bool,
}

struct Authorized<'a> {
    tx: Transaction<'a, Postgres>,
    merchant: Merchant,
    user: Option<Uuid>,
    key_id: Option<Uuid>,
}

impl Store {
    async fn invoice_actor(
        &self,
        actor: InvoiceActor<'_>,
        write: bool,
    ) -> Result<Authorized<'_>, ApiError> {
        match actor {
            InvoiceActor::User(identity, id) => {
                let (mut tx, user) = self.transaction(identity, Some(id), false).await?;
                let role = member(&mut tx, id, user).await?;
                if write && role == Role::Viewer {
                    return Err(ApiError::forbidden());
                }
                let merchant = lock(&mut tx, id).await?;
                if write && merchant.status == ApprovalStatus::Suspended {
                    return Err(ApiError::forbidden());
                }
                Ok(Authorized {
                    tx,
                    merchant,
                    user: Some(user),
                    key_id: None,
                })
            }
            InvoiceActor::ApiKey(token) => {
                let (id, hash) = keys::parse(token)?;
                let mut tx = self.pool.begin().await?;
                context(&mut tx, None, Some(id), false).await?;
                // Authenticate before locking the untrusted tenant ID. Keep the
                // key share-locked so revocation cannot race this transaction.
                let (key_id, scope): (Uuid, KeyScope) = sqlx::query_as(
                    "SELECT id,scope FROM api_keys WHERE merchant_id=$1 AND token_hash=$2 \
                     AND revoked_at IS NULL FOR SHARE",
                )
                .bind(id)
                .bind(hash)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(ApiError::unauthorized)?;
                if write && scope != KeyScope::Write {
                    return Err(ApiError::forbidden());
                }
                let merchant = lock(&mut tx, id).await?;
                if merchant.status == ApprovalStatus::Suspended {
                    return Err(ApiError::forbidden());
                }
                Ok(Authorized {
                    tx,
                    merchant,
                    user: None,
                    key_id: Some(key_id),
                })
            }
        }
    }

    pub async fn create_invoice(
        &self,
        actor: InvoiceActor<'_>,
        origin: &str,
        idempotency_key: &str,
        input: InvoiceInput,
    ) -> Result<InvoiceCreation, ApiError> {
        self.create_invoice_on_network(actor, origin, SolanaNetwork::Devnet, idempotency_key, input)
            .await
    }

    pub async fn create_invoice_on_network(
        &self,
        actor: InvoiceActor<'_>,
        origin: &str,
        network: SolanaNetwork,
        idempotency_key: &str,
        input: InvoiceInput,
    ) -> Result<InvoiceCreation, ApiError> {
        validate_idempotency_key(idempotency_key)?;
        let origin = validate_frontend_origin(origin)
            .map_err(|_| ApiError::invalid("Invalid frontend origin"))?;
        let input = NormalizedInput::new(input)?;
        let request_hash = input.fingerprint();
        let Authorized {
            mut tx,
            merchant,
            user,
            key_id,
        } = self.invoice_actor(actor, true).await?;
        // Authorization and suspension checks precede replay; wallet selection does
        // not. A changed default wallet must never retarget an existing invoice.
        if let Some(record) = sqlx::query_as::<_, InvoiceRecord>(
            "SELECT *,expires_at<=clock_timestamp() AS expired FROM invoices \
             WHERE merchant_id=$1 AND idempotency_key=$2",
        )
        .bind(merchant.id)
        .bind(idempotency_key)
        .fetch_optional(&mut *tx)
        .await?
        {
            if record.network != network.as_str() {
                return Err(ApiError::conflict(
                    "Idempotency key already belongs to a different network",
                ));
            }
            if record.request_hash != request_hash {
                return Err(ApiError::conflict(
                    "Idempotency key already used for a different invoice",
                ));
            }
            let invoice = record.into_invoice(false)?;
            tx.commit().await?;
            return Ok(InvoiceCreation {
                invoice,
                created: false,
            });
        }
        let (wallet_id, recipient, verified_at): (Uuid, String, DateTime<Utc>) = sqlx::query_as(
            "SELECT id,address,verified_at FROM receiving_wallets WHERE merchant_id=$1 \
             AND network=$2 AND is_default AND verified_at IS NOT NULL",
        )
        .bind(merchant.id)
        .bind(network.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::conflict("A verified default receiving wallet is required"))?;
        // Capture issuance time after authorization and lock waits, not at
        // transaction start, so a new invoice gets its full 30-minute lifetime.
        let created_at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let expires_at = created_at + Duration::minutes(30);
        let reference = random_reference();
        let token = checkout_token(merchant.id);
        let policy = policy_snapshot(wallet_id, verified_at, network);
        let record = sqlx::query_as::<_, InvoiceRecord>(
            "INSERT INTO invoices \
             (id,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,\
             amount_base_units,reference,description,external_id,policy,checkout_origin,\
             checkout_token,idempotency_key,request_hash,created_at,expires_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19) \
             RETURNING *,expires_at<=clock_timestamp() AS expired",
        )
        .bind(Uuid::new_v4())
        .bind(merchant.id)
        .bind(wallet_id)
        .bind(&merchant.name)
        .bind(recipient)
        .bind(network.as_str())
        .bind(network.usdc_mint())
        .bind(i16::from(USDC_DECIMALS))
        .bind(input.amount.base_units().to_string())
        .bind(reference)
        .bind(input.description)
        .bind(input.external_id)
        .bind(policy)
        .bind(origin)
        .bind(token)
        .bind(idempotency_key)
        .bind(request_hash)
        .bind(created_at)
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await?;
        let metadata = match key_id {
            Some(key_id) => json!({"invoice_id":record.id,"key_id":key_id}),
            None => json!({"invoice_id":record.id}),
        };
        if let Some(user) = user {
            audit(&mut tx, merchant.id, user, "invoice.created", metadata).await?;
        } else {
            sqlx::query(
                "INSERT INTO audit_events (id,merchant_id,actor_user_id,action,metadata) \
                 VALUES ($1,$2,NULL,'invoice.created',$3)",
            )
            .bind(Uuid::new_v4())
            .bind(merchant.id)
            .bind(metadata)
            .execute(&mut *tx)
            .await?;
        }
        let invoice = record.into_invoice(false)?;
        tx.commit().await?;
        Ok(InvoiceCreation {
            invoice,
            created: true,
        })
    }

    pub async fn invoice(&self, actor: InvoiceActor<'_>, id: Uuid) -> Result<Invoice, ApiError> {
        self.invoice_on_network(actor, SolanaNetwork::Devnet, id)
            .await
    }

    pub async fn invoice_on_network(
        &self,
        actor: InvoiceActor<'_>,
        network: SolanaNetwork,
        id: Uuid,
    ) -> Result<Invoice, ApiError> {
        let Authorized {
            mut tx, merchant, ..
        } = self.invoice_actor(actor, false).await?;
        let record = sqlx::query_as::<_, InvoiceRecord>(
            "SELECT *,expires_at<=clock_timestamp() AS expired FROM invoices \
             WHERE merchant_id=$1 AND id=$2 AND network=$3",
        )
        .bind(merchant.id)
        .bind(id)
        .bind(network.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(ApiError::not_found)?;
        let invoice = record.into_invoice(merchant.status == ApprovalStatus::Suspended)?;
        tx.commit().await?;
        Ok(invoice)
    }

    pub async fn invoices(
        &self,
        actor: InvoiceActor<'_>,
        after: Option<Uuid>,
    ) -> Result<Vec<Invoice>, ApiError> {
        self.invoices_on_network(actor, SolanaNetwork::Devnet, after)
            .await
    }

    pub async fn invoices_on_network(
        &self,
        actor: InvoiceActor<'_>,
        network: SolanaNetwork,
        after: Option<Uuid>,
    ) -> Result<Vec<Invoice>, ApiError> {
        let Authorized {
            mut tx, merchant, ..
        } = self.invoice_actor(actor, false).await?;
        let records = sqlx::query_as::<_, InvoiceRecord>(
            "SELECT *,expires_at<=clock_timestamp() AS expired FROM invoices \
             WHERE merchant_id=$1 AND network=$2 AND ($3::uuid IS NULL OR id>$3) ORDER BY id LIMIT 100",
        )
        .bind(merchant.id)
        .bind(network.as_str())
        .bind(after)
        .fetch_all(&mut *tx)
        .await?;
        let invoices = records
            .into_iter()
            .map(|record| record.into_invoice(merchant.status == ApprovalStatus::Suspended))
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit().await?;
        Ok(invoices)
    }

    pub async fn public_checkout(&self, token: &str) -> Result<PublicCheckout, ApiError> {
        self.public_checkout_on_network(SolanaNetwork::Devnet, token)
            .await
    }

    pub async fn public_checkout_on_network(
        &self,
        network: SolanaNetwork,
        token: &str,
    ) -> Result<PublicCheckout, ApiError> {
        let merchant = parse_checkout_token(token).ok_or_else(ApiError::not_found)?;
        let mut tx = self.pool.begin().await?;
        context(&mut tx, None, Some(merchant), false).await?;
        // The UUID selects an RLS context only. The entire capability must match.
        let record = sqlx::query_as::<_, InvoiceRecord>(
            "SELECT i.*,i.expires_at<=clock_timestamp() AS expired FROM invoices i \
             JOIN merchants m ON m.id=i.merchant_id \
             WHERE i.merchant_id=$1 AND i.checkout_token=$2 AND i.network=$3 AND m.status<>'suspended'",
        )
        .bind(merchant)
        .bind(token)
        .bind(network.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(ApiError::not_found)?;
        let checkout = record.into_public()?;
        tx.commit().await?;
        Ok(checkout)
    }
}

struct NormalizedInput {
    amount: ExactAmount,
    description: Option<String>,
    external_id: Option<String>,
}

impl NormalizedInput {
    fn new(input: InvoiceInput) -> Result<Self, ApiError> {
        let amount = ExactAmount::parse(&input.amount, USDC_DECIMALS)
            .map_err(|_| ApiError::invalid("Amount must be a positive decimal with at most 6 fractional digits within u64 base units"))?;
        Ok(Self {
            amount,
            description: normalize_text(input.description, 500, false)?,
            external_id: normalize_text(input.external_id, 120, true)?,
        })
    }

    fn fingerprint(&self) -> String {
        // A length-delimited JSON tuple distinguishes null, empty, and field
        // boundaries. Only normalized client data participates, never the wallet.
        let payload = json!([
            self.amount.base_units().to_string(),
            self.description,
            self.external_id
        ]);
        hex::encode(Sha256::digest(payload.to_string().as_bytes()))
    }
}

fn normalize_text(
    value: Option<String>,
    max: usize,
    nonempty: bool,
) -> Result<Option<String>, ApiError> {
    value
        .map(|value| {
            // Reject controls before trimming so surrounding newlines cannot disappear.
            let trimmed = value.trim();
            if value.chars().any(char::is_control)
                || trimmed.chars().count() > max
                || (nonempty && trimmed.is_empty())
            {
                return Err(ApiError::invalid(
                    "Invoice text is empty, too long, or contains control characters",
                ));
            }
            Ok(trimmed.to_owned())
        })
        .transpose()
}

fn validate_idempotency_key(key: &str) -> Result<(), ApiError> {
    if !(1..=128).contains(&key.len()) || !key.bytes().all(|b| (b'!'..=b'~').contains(&b)) {
        return Err(ApiError::invalid(
            "Idempotency key must contain 1 to 128 visible ASCII characters",
        ));
    }
    Ok(())
}

fn policy_snapshot(wallet_id: Uuid, verified_at: DateTime<Utc>, network: SolanaNetwork) -> Value {
    let mint = network.usdc_mint();
    json!({
        "version": format!("{}-usdc-v1", network.as_str()),
        "decision": "allow",
        "network": network.as_str(), "mint": mint, "decimals": USDC_DECIMALS,
        "evidence": {
            "wallet_id": wallet_id,
            "wallet_verified_at": verified_at,
            "wallet_proof": "Receiving wallet ownership verified at issuance.",
            "settlement_verification": "Expected RPC verification by a separate finalization worker; payment requires persisted finalized evidence."
        },
        "limitations": [
            "The supported USDC mint is fixed for this deployment. Live mint account scoring is not run at invoice creation.",
            "Settlement verification requires a running worker and a trusted RPC endpoint for the configured network.",
            "Partial payments are not aggregated."
        ],
        "test_mode": network.test_mode(), "settlement_verification_enabled": true,
        "warning": network_warning(network)
    })
}

fn network_warning(network: SolanaNetwork) -> &'static str {
    match network {
        SolanaNetwork::Devnet => DEVNET_WARNING,
        SolanaNetwork::MainnetBeta => MAINNET_WARNING,
    }
}

fn random_reference() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bs58::encode(bytes).into_string()
}

fn checkout_token(merchant: Uuid) -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    format!("{merchant}.{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn parse_checkout_token(token: &str) -> Option<Uuid> {
    if token.len() != 80 {
        return None;
    }
    let (merchant, secret) = token.split_once('.')?;
    let id = Uuid::parse_str(merchant).ok()?;
    if id.to_string() != merchant {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(secret).ok()?;
    (bytes.len() == 32 && URL_SAFE_NO_PAD.encode(bytes) == secret).then_some(id)
}

fn solana_pay_uri(recipient: &str, amount: ExactAmount, reference: &str, mint: &str) -> String {
    zeroclaw_solana_core::pay::transfer_request_url(
        recipient,
        &amount.to_decimal_string(),
        mint,
        None,
        Some(reference),
    )
}

impl InvoiceRecord {
    fn amount(&self) -> Result<ExactAmount, ApiError> {
        let units = self
            .amount_base_units
            .parse::<u64>()
            .map_err(|error| ApiError::from(sqlx::Error::Decode(Box::new(error))))?;
        ExactAmount::from_base_units(units, USDC_DECIMALS)
            .map_err(|error| ApiError::from(sqlx::Error::Decode(Box::new(error))))
    }

    fn effective_status(&self) -> String {
        if self.expired && self.status == "pending" {
            "expired".to_owned()
        } else {
            self.status.clone()
        }
    }

    fn payment_url(&self, amount: ExactAmount, suspended: bool) -> Option<String> {
        (!suspended && !self.expired && self.status == "pending")
            .then(|| solana_pay_uri(&self.recipient, amount, &self.reference, &self.mint))
    }

    fn into_invoice(self, suspended: bool) -> Result<Invoice, ApiError> {
        let amount = self.amount()?;
        let status = self.effective_status();
        let solana_pay_url = self.payment_url(amount, suspended);
        let network = SolanaNetwork::from_str(&self.network)
            .map_err(|_| ApiError::invalid("Invalid persisted invoice network"))?;
        let test_mode = network.test_mode();
        Ok(Invoice {
            id: self.id,
            merchant_id: self.merchant_id,
            wallet_id: self.wallet_id,
            recipient: self.recipient,
            network: self.network,
            mint: self.mint,
            decimals: self.decimals,
            amount_base_units: self.amount_base_units,
            amount: amount.to_decimal_string(),
            reference: self.reference,
            description: self.description,
            external_id: self.external_id,
            status,
            payment_receipt: self.payment_receipt,
            payment_review_required: self.payment_review_required,
            policy: self.policy,
            checkout_url: format!(
                "{}/#/checkout/{}",
                self.checkout_origin, self.checkout_token
            ),
            solana_pay_url,
            created_at: self.created_at,
            expires_at: self.expires_at,
            test_mode,
            settlement_verification_enabled: true,
            warning: network_warning(network),
        })
    }

    fn into_public(self) -> Result<PublicCheckout, ApiError> {
        let amount = self.amount()?;
        let status = self.effective_status();
        let solana_pay_url = self.payment_url(amount, false);
        let network = SolanaNetwork::from_str(&self.network)
            .map_err(|_| ApiError::invalid("Invalid persisted invoice network"))?;
        Ok(PublicCheckout {
            merchant_name: self.merchant_name,
            recipient: self.recipient,
            network: self.network,
            mint: self.mint,
            decimals: self.decimals,
            amount_base_units: self.amount_base_units,
            amount: amount.to_decimal_string(),
            reference: self.reference,
            description: self.description,
            status,
            payment_receipt: self.payment_receipt,
            payment_review_required: self.payment_review_required,
            expires_at: self.expires_at,
            solana_pay_url,
            test_mode: network.test_mode(),
            settlement_verification_enabled: true,
            warning: network_warning(network),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(amount: &str) -> InvoiceInput {
        InvoiceInput {
            amount: amount.into(),
            description: None,
            external_id: None,
        }
    }

    #[test]
    fn amounts_and_payloads_are_canonical_and_exact() {
        let a = NormalizedInput::new(input("00012.340000")).unwrap();
        let b = NormalizedInput::new(input("12.34")).unwrap();
        assert_eq!(a.amount.base_units().to_string(), "12340000");
        assert_eq!(a.fingerprint(), b.fingerprint());
        let max = NormalizedInput::new(input("18446744073709.551615")).unwrap();
        assert_eq!(max.amount.base_units(), u64::MAX);
        for bad in [
            "0",
            "-1",
            "+1",
            "1e2",
            "1.0000000",
            " 1",
            "1 ",
            "18446744073709.551616",
        ] {
            assert!(NormalizedInput::new(input(bad)).is_err(), "{bad}");
        }
        let mut changed = input("12.34");
        changed.description = Some("  public description  ".into());
        let normalized = NormalizedInput::new(changed.clone()).unwrap();
        assert_eq!(
            normalized.description.as_deref(),
            Some("public description")
        );
        assert_ne!(a.fingerprint(), normalized.fingerprint());
        changed.description = Some("public description".into());
        assert_eq!(
            normalized.fingerprint(),
            NormalizedInput::new(changed).unwrap().fingerprint()
        );
        for value in ["\ntext", "text\n", "a\tb", "\0", "a\u{7f}"] {
            assert!(normalize_text(Some(value.into()), 500, false).is_err());
        }
        assert!(normalize_text(Some(" ".into()), 120, true).is_err());
        assert!(normalize_text(Some("a".repeat(121)), 120, true).is_err());
        assert!(normalize_text(Some("a".repeat(501)), 500, false).is_err());
        assert_eq!(
            normalize_text(Some(" é ".into()), 1, true)
                .unwrap()
                .as_deref(),
            Some("é")
        );
        assert!(serde_json::from_value::<InvoiceInput>(
            json!({"amount":"1","network":"mainnet-beta"})
        )
        .is_err());
        assert!(serde_json::from_value::<InvoiceInput>(json!({"amount":"1"})).is_ok());
    }

    #[test]
    fn idempotency_keys_are_exact_visible_ascii_not_trimmed() {
        for valid in ["!", "abc-123_~", &"x".repeat(128)] {
            validate_idempotency_key(valid).unwrap();
        }
        for bad in [
            "",
            " key",
            "key ",
            "a b",
            "a\n",
            "é",
            "\u{7f}",
            &"x".repeat(129),
        ] {
            assert!(validate_idempotency_key(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn capabilities_are_random_canonical_and_tenant_bound() {
        let merchant = Uuid::new_v4();
        let first = checkout_token(merchant);
        assert_eq!(parse_checkout_token(&first), Some(merchant));
        assert_ne!(first, checkout_token(merchant));
        for bad in [
            "".to_owned(),
            format!("{first}="),
            format!(" {first}"),
            format!(
                "{}.{}",
                merchant.simple(),
                URL_SAFE_NO_PAD.encode([0u8; 32])
            ),
            format!("{merchant}.{}", URL_SAFE_NO_PAD.encode([0u8; 31])),
            format!("{merchant}.{}", "_".repeat(43)),
        ] {
            assert!(parse_checkout_token(&bad).is_none(), "{bad}");
        }
        let reference = random_reference();
        assert_eq!(bs58::decode(&reference).into_vec().unwrap().len(), 32);
        assert_ne!(reference, random_reference());
    }

    #[test]
    fn uri_is_exact_and_does_not_imply_a_wallet_network() {
        let amount = ExactAmount::parse("18446744073709.551615", 6).unwrap();
        assert_eq!(
            solana_pay_uri(
                "receiver",
                amount,
                "reference",
                SolanaNetwork::Devnet.usdc_mint(),
            ),
            format!(
                "solana:receiver?amount=18446744073709.551615&spl-token={}&reference=reference",
                SolanaNetwork::Devnet.usdc_mint()
            )
        );
        assert_eq!(
            solana_pay_uri(
                "receiver",
                ExactAmount::parse("0.000001", 6).unwrap(),
                "ref",
                SolanaNetwork::Devnet.usdc_mint()
            ),
            format!(
                "solana:receiver?amount=0.000001&spl-token={}&reference=ref",
                SolanaNetwork::Devnet.usdc_mint()
            )
        );
    }

    fn record() -> InvoiceRecord {
        let merchant = Uuid::new_v4();
        InvoiceRecord {
            id: Uuid::new_v4(),
            merchant_id: merchant,
            wallet_id: Uuid::new_v4(),
            merchant_name: "Snapshot shop".into(),
            recipient: "receiver".into(),
            network: SolanaNetwork::Devnet.as_str().into(),
            mint: SolanaNetwork::Devnet.usdc_mint().into(),
            decimals: 6,
            amount_base_units: u64::MAX.to_string(),
            reference: random_reference(),
            description: Some("Public description".into()),
            external_id: Some("private-order".into()),
            status: "pending".into(),
            payment_receipt: None,
            payment_review_required: false,
            policy: json!({"private":"policy"}),
            checkout_origin: "https://pay.example".into(),
            checkout_token: checkout_token(merchant),
            request_hash: "f".repeat(64),
            created_at: Utc::now(),
            expires_at: Utc::now() + chrono::Duration::minutes(30),
            expired: false,
        }
    }

    #[test]
    fn policy_is_versioned_and_records_verification_evidence_and_limitations() {
        let wallet_id = Uuid::new_v4();
        let verified_at = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let policy = policy_snapshot(wallet_id, verified_at, SolanaNetwork::Devnet);
        assert_eq!(policy["version"], "devnet-usdc-v1");
        assert_eq!(policy["decision"], "allow");
        assert_eq!(policy["network"], "devnet");
        assert_eq!(policy["mint"], SolanaNetwork::Devnet.usdc_mint());
        assert_eq!(policy["evidence"]["wallet_id"], json!(wallet_id));
        assert_eq!(policy["evidence"]["wallet_verified_at"], json!(verified_at));
        assert_eq!(
            policy["limitations"],
            json!([
                "The supported USDC mint is fixed for this deployment. Live mint account scoring is not run at invoice creation.",
                "Settlement verification requires a running worker and a trusted RPC endpoint for the configured network.",
                "Partial payments are not aggregated."
            ])
        );
        assert_eq!(policy["test_mode"], true);
        assert_eq!(policy["settlement_verification_enabled"], true);
        assert!(policy["evidence"]["wallet_proof"]
            .as_str()
            .unwrap()
            .contains("ownership"));
        assert!(policy["evidence"]["settlement_verification"]
            .as_str()
            .unwrap()
            .contains("Expected RPC verification"));
        assert_eq!(policy["warning"], DEVNET_WARNING);
        for required in [
            "DEVNET TEST ONLY",
            "manually switch",
            "no financial value",
            "separate worker",
            "finalized devnet transactions",
        ] {
            assert!(DEVNET_WARNING.contains(required), "{required}");
        }
        let mainnet_policy = policy_snapshot(wallet_id, verified_at, SolanaNetwork::MainnetBeta);
        assert_eq!(mainnet_policy["network"], "mainnet-beta");
        assert_eq!(
            mainnet_policy["mint"],
            SolanaNetwork::MainnetBeta.usdc_mint()
        );
        assert_eq!(mainnet_policy["test_mode"], false);
        assert!(MAINNET_WARNING.contains("real USDC"));
    }

    fn receipt() -> Value {
        json!({
            "signature": "persisted-transaction-signature",
            "transfer_index": "0",
            "slot": 123456,
            "block_time": "2026-01-01T00:00:00Z",
            "amount_base_units": u64::MAX.to_string(),
            "network": "devnet",
            "finalized": true,
            "overpaid": false
        })
    }

    #[test]
    fn rendering_paid_preserves_persisted_status_and_receipt_after_expiry() {
        for expired in [false, true] {
            let mut paid = record();
            paid.status = "paid".into();
            paid.payment_receipt = Some(receipt());
            paid.payment_review_required = true;
            paid.expired = expired;
            let invoice = paid.into_invoice(false).unwrap();
            assert_eq!(invoice.status, "paid");
            assert_eq!(invoice.payment_receipt, Some(receipt()));
            assert!(invoice.payment_review_required);
            assert!(invoice.solana_pay_url.is_none());

            let mut paid = record();
            paid.status = "paid".into();
            paid.payment_receipt = Some(receipt());
            paid.expired = expired;
            let value = serde_json::to_value(paid.into_public().unwrap()).unwrap();
            assert_eq!(value["status"], "paid");
            assert_eq!(value["payment_receipt"], receipt());
            assert_eq!(value["payment_review_required"], false);
            assert!(value["solana_pay_url"].is_null());
            for private in [
                "id",
                "merchant_id",
                "wallet_id",
                "external_id",
                "policy",
                "review_note",
                "checkout_token",
                "checkout_url",
                "request_hash",
                "idempotency_key",
            ] {
                assert!(value.get(private).is_none(), "{private}");
                assert!(value["payment_receipt"].get(private).is_none(), "{private}");
            }
        }
    }

    #[test]
    fn rendering_review_preserves_status_without_payment_url_or_receipt() {
        for expired in [false, true] {
            let mut review = record();
            review.status = "review_required".into();
            review.payment_review_required = true;
            review.expired = expired;
            let invoice = review.into_invoice(false).unwrap();
            assert_eq!(invoice.status, "review_required");
            assert!(invoice.payment_review_required);
            assert!(invoice.payment_receipt.is_none());
            assert!(invoice.solana_pay_url.is_none());

            let mut review = record();
            review.status = "review_required".into();
            review.payment_review_required = true;
            review.expired = expired;
            let checkout = review.into_public().unwrap();
            assert_eq!(checkout.status, "review_required");
            assert!(checkout.payment_review_required);
            assert!(checkout.payment_receipt.is_none());
            assert!(checkout.solana_pay_url.is_none());
        }
    }

    #[test]
    fn rendering_does_not_infer_payment_or_rewrite_stored_policy() {
        let mut pending = record();
        pending.policy = json!({
            "version": "devnet-usdc-v1",
            "settlement_verification_enabled": false,
            "warning": "Historical policy warning"
        });
        let stored_policy = pending.policy.clone();
        let invoice = pending.into_invoice(false).unwrap();
        assert_eq!(invoice.policy, stored_policy);
        assert!(invoice.settlement_verification_enabled);
        assert_eq!(invoice.status, "pending");
        assert!(invoice.payment_receipt.is_none());
        assert!(!invoice.payment_review_required);
        assert!(invoice.solana_pay_url.is_some());

        let mut pending = record();
        pending.payment_review_required = true;
        let checkout = pending.into_public().unwrap();
        assert_eq!(checkout.status, "pending");
        assert!(checkout.payment_receipt.is_none());
        assert!(checkout.payment_review_required);
    }

    #[test]
    fn rendering_pending_does_not_imply_settlement_and_limits_public_fields() {
        let value = serde_json::to_value(record().into_public().unwrap()).unwrap();
        assert_eq!(value["amount_base_units"], u64::MAX.to_string());
        assert_eq!(value["amount"], "18446744073709.551615");
        assert_eq!(value["test_mode"], true);
        assert_eq!(value["settlement_verification_enabled"], true);
        assert_eq!(value["status"], "pending");
        assert!(value["payment_receipt"].is_null());
        assert_eq!(value["payment_review_required"], false);
        assert!(value["warning"]
            .as_str()
            .unwrap()
            .contains("manually switch"));
        for private in [
            "id",
            "merchant_id",
            "wallet_id",
            "external_id",
            "policy",
            "review_note",
            "checkout_token",
            "checkout_url",
            "request_hash",
            "idempotency_key",
        ] {
            assert!(value.get(private).is_none(), "{private}");
        }
        let mut expired = record();
        expired.expired = true;
        let checkout = expired.into_public().unwrap();
        assert_eq!(checkout.status, "expired");
        assert!(checkout.solana_pay_url.is_none());
        let mut stored_expired = record();
        stored_expired.status = "expired".into();
        assert!(stored_expired
            .into_public()
            .unwrap()
            .solana_pay_url
            .is_none());
        assert!(record()
            .into_invoice(true)
            .unwrap()
            .solana_pay_url
            .is_none());
        let invoice = serde_json::to_value(record().into_invoice(false).unwrap()).unwrap();
        assert!(invoice["checkout_url"]
            .as_str()
            .unwrap()
            .starts_with("https://pay.example/#/checkout/"));
        assert_eq!(invoice["status"], "pending");
        for private in ["checkout_token", "request_hash", "idempotency_key"] {
            assert!(invoice.get(private).is_none());
        }
    }
}
