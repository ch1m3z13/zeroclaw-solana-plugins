//! Durable reconciliation; RPC and pure verification happen outside transactions.
//! The pool must use a separately granted, non-BYPASSRLS backend worker role.
use std::fmt;

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;
use zeroclaw_solana_core::{amount::USDC_DECIMALS, network::SolanaNetwork};

use crate::{
    error::ApiError,
    store::context,
    verification::{ExpectedPayment, VerifiedTransfer},
};

pub struct ReconciliationJob {
    pub invoice_id: Uuid,
    pub merchant_id: Uuid,
    pub lease_token: Uuid,
    pub expected: ExpectedPayment,
    pub high_watermark: Option<String>,
    pub scan_before: Option<String>,
    pub scan_head: Option<String>,
}

// ExpectedPayment deliberately does not require Debug (or expose checkout data).
impl fmt::Debug for ReconciliationJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReconciliationJob")
            .field("invoice_id", &self.invoice_id)
            .field("merchant_id", &self.merchant_id)
            .field("lease_token", &self.lease_token)
            .field("high_watermark", &self.high_watermark)
            .field("scan_before", &self.scan_before)
            .field("scan_head", &self.scan_head)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct ReconciliationStore {
    pool: PgPool,
}

#[derive(FromRow)]
struct Snapshot {
    reference: String,
    recipient: String,
    network: String,
    mint: String,
    amount_base_units: String,
    decimals: i16,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    status: String,
    payment_receipt: Option<serde_json::Value>,
    payment_review_required: bool,
}

impl Snapshot {
    fn expected(&self) -> Result<ExpectedPayment, ApiError> {
        let network = self
            .network
            .parse::<SolanaNetwork>()
            .map_err(|_| ApiError::invalid("Unsupported persisted invoice network"))?;
        let amount = self
            .amount_base_units
            .parse::<u64>()
            .map_err(|_| ApiError::invalid("Invalid persisted invoice amount"))?;
        if self.mint != network.usdc_mint()
            || self.decimals != i16::from(USDC_DECIMALS)
            || amount == 0
        {
            return Err(ApiError::invalid("Unsupported persisted invoice terms"));
        }
        Ok(ExpectedPayment {
            reference: self.reference.clone(),
            recipient: self.recipient.clone(),
            network,
            mint: self.mint.clone(),
            amount,
            decimals: 6,
            created_at: self.created_at,
            expires_at: self.expires_at,
        })
    }
}

#[derive(FromRow)]
struct Progress {
    high_watermark: Option<String>,
    scan_head: Option<String>,
}

impl ReconciliationStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn transaction(&self) -> Result<Transaction<'_, Postgres>, ApiError> {
        let mut tx = self.pool.begin().await?;
        // Clear pooled tenant/operator context; never provision an OIDC identity.
        context(&mut tx, None, None, false).await?;
        sqlx::query("SELECT set_config('app.worker','true',true)")
            .execute(&mut *tx)
            .await?;
        Ok(tx)
    }

    pub async fn check_runtime_role(&self) -> Result<(), String> {
        let mut tx = self
            .transaction()
            .await
            .map_err(|_| "Cannot inspect worker database role".to_owned())?;
        let privileged: bool = sqlx::query_scalar(
            "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname=current_user",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| "Cannot inspect worker database role".to_owned())?;
        if privileged {
            return Err(
                "The worker database role must not be a superuser or have BYPASSRLS".into(),
            );
        }
        let grants_ok: bool = sqlx::query_scalar(
            "SELECT has_table_privilege('public.invoices','SELECT') \
             AND has_table_privilege('public.merchants','SELECT') \
             AND has_table_privilege('public.reconciliation_jobs','SELECT') \
             AND has_table_privilege('public.reconciliation_jobs','UPDATE') \
             AND has_table_privilege('public.payment_observations','SELECT') \
             AND has_table_privilege('public.payment_observations','INSERT') \
             AND has_table_privilege('public.audit_events','INSERT') \
             AND has_column_privilege('public.invoices','status','UPDATE') \
             AND has_column_privilege('public.invoices','payment_receipt','UPDATE') \
             AND has_column_privilege('public.invoices','payment_review_required','UPDATE') \
             AND NOT EXISTS (SELECT 1 FROM pg_attribute \
                 WHERE attrelid='public.invoices'::regclass AND attnum>0 AND NOT attisdropped \
                 AND attname NOT IN ('status','payment_receipt','payment_review_required') \
                 AND has_column_privilege('public.invoices',attname,'UPDATE')) \
             AND NOT has_any_column_privilege('public.payment_observations','UPDATE') \
             AND NOT has_table_privilege('public.payment_observations','DELETE,TRUNCATE')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| "Cannot inspect worker database grants".to_owned())?;
        if !grants_ok {
            return Err("Worker database grants must permit reconciliation without invoice-term or evidence mutation".into());
        }
        tx.commit()
            .await
            .map_err(|_| "Cannot inspect worker database role".to_owned())?;
        Ok(())
    }

    pub async fn claim(&self) -> Result<Option<ReconciliationJob>, ApiError> {
        let mut tx = self.transaction().await?;
        // Do not filter paid/expired invoices or merchant approval: duplicate and
        // late funds must still be observed until a successful retention scan.
        let row =
            sqlx::query_as::<_, (Uuid, Uuid, Option<String>, Option<String>, Option<String>)>(
                "SELECT invoice_id,merchant_id,high_watermark,scan_before,scan_head \
             FROM public.reconciliation_jobs \
             WHERE NOT complete AND run_at<=clock_timestamp() \
             AND (lease_until IS NULL OR lease_until<=clock_timestamp()) \
             ORDER BY run_at,invoice_id LIMIT 1 FOR UPDATE SKIP LOCKED",
            )
            .fetch_optional(&mut *tx)
            .await?;
        let Some((invoice_id, merchant_id, high_watermark, scan_before, scan_head)) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let expected = snapshot(&mut tx, invoice_id, merchant_id)
            .await?
            .expected()?;
        let lease_token = Uuid::new_v4();
        sqlx::query(
            "UPDATE public.reconciliation_jobs \
             SET lease_token=$2,lease_until=clock_timestamp()+interval '60 seconds', \
             attempts=CASE WHEN attempts<9223372036854775807 THEN attempts+1 ELSE attempts END \
             WHERE invoice_id=$1",
        )
        .bind(invoice_id)
        .bind(lease_token)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(ReconciliationJob {
            invoice_id,
            merchant_id,
            lease_token,
            expected,
            high_watermark,
            scan_before,
            scan_head,
        }))
    }

    pub async fn renew(&self, job: &ReconciliationJob) -> Result<bool, ApiError> {
        let mut tx = self.transaction().await?;
        if lock_lease(&mut tx, job).await?.is_none() {
            return Ok(false);
        }
        let changed = sqlx::query(
            "UPDATE public.reconciliation_jobs \
             SET lease_until=clock_timestamp()+interval '60 seconds' \
             WHERE invoice_id=$1 AND lease_token=$2 AND lease_until>clock_timestamp() AND NOT complete",
        )
        .bind(job.invoice_id)
        .bind(job.lease_token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(changed == 1)
    }

    /// True means the lease was valid, including for duplicate evidence. All
    /// evidence, invoice changes and audit entries commit in the same transaction.
    pub async fn observe(
        &self,
        job: &ReconciliationJob,
        transfer: &VerifiedTransfer,
    ) -> Result<bool, ApiError> {
        let mut tx = self.transaction().await?;
        if lock_lease(&mut tx, job).await?.is_none() {
            return Ok(false);
        }
        let invoice = snapshot(&mut tx, job.invoice_id, job.merchant_id).await?;
        // Re-read immutable terms rather than trusting the public job fields.
        let expected = invoice.expected()?;
        let late = transfer.block_time.timestamp() >= expected.expires_at.timestamp();
        let slot = i64::try_from(transfer.slot)
            .map_err(|_| ApiError::invalid("Invalid finalized payment evidence"))?;
        if !signature(&transfer.signature)
            || !transfer_index(&transfer.transfer_index)
            || transfer.amount == 0
            || transfer.block_time.timestamp() < expected.created_at.timestamp()
            || transfer.late != late
            || transfer.block_time.timestamp_subsec_nanos() != 0
        {
            return Err(ApiError::invalid("Invalid finalized payment evidence"));
        }
        // A row lock wait on the invoice must not revive an expired lease.
        if !lease_valid(&mut tx, job).await? {
            return Ok(false);
        }
        let classification = if late {
            "late"
        } else {
            match transfer.amount.cmp(&expected.amount) {
                std::cmp::Ordering::Less => "underpaid",
                std::cmp::Ordering::Equal => "paid",
                std::cmp::Ordering::Greater => "overpaid",
            }
        };
        let inserted = sqlx::query(
            "INSERT INTO public.payment_observations \
             (id,invoice_id,merchant_id,network,signature,transfer_index,slot,block_time,amount_base_units,classification) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) \
             ON CONFLICT (network,signature,transfer_index) DO NOTHING",
        )
        .bind(Uuid::new_v4())
        .bind(job.invoice_id)
        .bind(job.merchant_id)
        .bind(expected.network.as_str())
        .bind(&transfer.signature)
        .bind(&transfer.transfer_index)
        .bind(slot)
        .bind(transfer.block_time)
        .bind(transfer.amount.to_string())
        .bind(classification)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted != 0 {
            let full_on_time = !late && transfer.amount >= expected.amount;
            let was_paid = invoice.status == "paid";
            let status = if was_paid || full_on_time {
                "paid"
            } else if late {
                "review_required"
            } else {
                invoice.status.as_str()
            };
            let review =
                invoice.payment_review_required || was_paid || late || classification == "overpaid";
            let receipt = if full_on_time && !was_paid {
                Some(json!({
                    "signature": transfer.signature,
                    "transfer_index": transfer.transfer_index,
                    "slot": transfer.slot,
                    "block_time": transfer.block_time,
                    "amount_base_units": transfer.amount.to_string(),
                    "network": expected.network.as_str(),
                    "finalized": true,
                    "overpaid": classification == "overpaid",
                }))
            } else {
                invoice.payment_receipt.clone()
            };
            if status != invoice.status
                || receipt != invoice.payment_receipt
                || review != invoice.payment_review_required
            {
                sqlx::query(
                    "UPDATE public.invoices SET status=$3,payment_receipt=$4,payment_review_required=$5 \
                     WHERE id=$1 AND merchant_id=$2",
                )
                .bind(job.invoice_id)
                .bind(job.merchant_id)
                .bind(status)
                .bind(receipt)
                .bind(review)
                .execute(&mut *tx)
                .await?;
            }
            worker_audit(
                &mut tx,
                job,
                if !was_paid && status == "paid" {
                    "invoice.paid"
                } else {
                    "payment.observed"
                },
                json!({
                    "invoice_id": job.invoice_id,
                    "signature": transfer.signature,
                    "transfer_index": transfer.transfer_index,
                    "amount_base_units": transfer.amount.to_string(),
                    "classification": classification,
                }),
            )
            .await?;
        }
        // Includes time spent waiting on a concurrent global dedup insert or
        // audit lock: expired work rolls back, even if some writes ran already.
        if !lease_valid(&mut tx, job).await? {
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }

    pub async fn finish_page(
        &self,
        job: &ReconciliationJob,
        head: Option<&str>,
        before: Option<&str>,
    ) -> Result<bool, ApiError> {
        let mut tx = self.transaction().await?;
        let Some(progress) = lock_lease(&mut tx, job).await? else {
            return Ok(false);
        };
        if head.is_some_and(|v| !signature(v)) || before.is_some_and(|v| !signature(v)) {
            return Err(ApiError::invalid("Invalid reconciliation page cursors"));
        }
        // Keep the initial head throughout a paginated cycle, including restarts.
        let head = progress.scan_head.as_deref().or(head);
        let changed = sqlx::query(
            "UPDATE public.reconciliation_jobs SET \
             high_watermark=CASE WHEN $3::text IS NULL THEN coalesce($2,high_watermark) ELSE high_watermark END, \
             scan_before=$3,scan_head=CASE WHEN $3::text IS NULL THEN NULL ELSE $2 END, \
             last_checked_at=CASE WHEN $3::text IS NULL THEN clock_timestamp() ELSE last_checked_at END, \
             complete=($3::text IS NULL AND clock_timestamp()>( \
                 SELECT expires_at+interval '24 hours' FROM public.invoices WHERE id=$1)), \
             run_at=clock_timestamp()+CASE WHEN $3::text IS NULL THEN interval '10 seconds' ELSE interval '0 seconds' END, \
             failures=0,last_error=NULL,lease_token=NULL,lease_until=NULL \
             WHERE invoice_id=$1 AND lease_token=$4 AND lease_until>clock_timestamp() AND NOT complete",
        )
        .bind(job.invoice_id)
        .bind(head.or(progress.high_watermark.as_deref().filter(|_| before.is_none())))
        .bind(before)
        .bind(job.lease_token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(changed == 1)
    }

    pub async fn retry(&self, job: &ReconciliationJob, code: &str) -> Result<bool, ApiError> {
        let mut tx = self.transaction().await?;
        if lock_lease(&mut tx, job).await?.is_none() {
            return Ok(false);
        }
        if !matches!(
            code,
            "rpc_error"
                | "missing_transaction"
                | "invalid_transaction"
                | "missing_block_time"
                | "unsupported_transaction"
                | "wrong_network"
                | "invalid_page"
        ) {
            return Err(ApiError::invalid("Invalid reconciliation error code"));
        }
        // PostgreSQL SET expressions use the old failures value: the first
        // failure waits 5s, then 10s, 20s, ... up to the 300s cap.
        let changed = sqlx::query(
            "UPDATE public.reconciliation_jobs SET \
             failures=CASE WHEN failures<2147483647 THEN failures+1 ELSE failures END,last_error=$2, \
             run_at=clock_timestamp()+make_interval(secs=>least(5*power(2,least(failures,6)),300)::double precision), \
             lease_token=NULL,lease_until=NULL \
             WHERE invoice_id=$1 AND lease_token=$3 AND lease_until>clock_timestamp() AND NOT complete",
        )
        .bind(job.invoice_id)
        .bind(code)
        .bind(job.lease_token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(changed == 1)
    }
}

async fn snapshot(
    tx: &mut Transaction<'_, Postgres>,
    invoice: Uuid,
    merchant: Uuid,
) -> Result<Snapshot, ApiError> {
    Ok(sqlx::query_as::<_, Snapshot>(
        "SELECT reference,recipient,network,mint,amount_base_units,decimals,created_at,expires_at,status, \
         payment_receipt,payment_review_required FROM public.invoices \
         WHERE id=$1 AND merchant_id=$2 FOR UPDATE",
    )
    .bind(invoice)
    .bind(merchant)
    .fetch_one(&mut **tx)
    .await?)
}

async fn lease_valid(
    tx: &mut Transaction<'_, Postgres>,
    job: &ReconciliationJob,
) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.reconciliation_jobs \
         WHERE invoice_id=$1 AND merchant_id=$2 AND lease_token=$3 \
         AND NOT complete AND lease_until>clock_timestamp())",
    )
    .bind(job.invoice_id)
    .bind(job.merchant_id)
    .bind(job.lease_token)
    .fetch_one(&mut **tx)
    .await?)
}

async fn lock_lease(
    tx: &mut Transaction<'_, Postgres>,
    job: &ReconciliationJob,
) -> Result<Option<Progress>, ApiError> {
    let progress = sqlx::query_as::<_, Progress>(
        "SELECT high_watermark,scan_head FROM public.reconciliation_jobs \
         WHERE invoice_id=$1 AND merchant_id=$2 AND lease_token=$3 AND NOT complete FOR UPDATE",
    )
    .bind(job.invoice_id)
    .bind(job.merchant_id)
    .bind(job.lease_token)
    .fetch_optional(&mut **tx)
    .await?;
    // Read clock_timestamp *after* locking: a waiter cannot revive a lease with
    // a timestamp evaluated before a long lock wait.
    if progress.is_some() && lease_valid(tx, job).await? {
        Ok(progress)
    } else {
        Ok(None)
    }
}

fn signature(value: &str) -> bool {
    if !(64..=88).contains(&value.len()) {
        return false;
    }
    let mut bytes = [0u8; 64];
    matches!(bs58::decode(value).onto(&mut bytes), Ok(64))
        && bs58::encode(bytes).into_string() == value
}

fn transfer_index(value: &str) -> bool {
    fn index(value: &str) -> bool {
        !value.is_empty()
            && (value == "0" || !value.starts_with('0'))
            && value.bytes().all(|c| c.is_ascii_digit())
            && value.parse::<u32>().is_ok()
    }
    let parts: Vec<_> = value.split(':').collect();
    match parts.as_slice() {
        ["outer", n] => index(n),
        ["inner", outer, n] => index(outer) && index(n),
        _ => false,
    }
}

async fn worker_audit(
    tx: &mut Transaction<'_, Postgres>,
    job: &ReconciliationJob,
    action: &str,
    metadata: serde_json::Value,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO public.audit_events (id,merchant_id,actor_user_id,action,metadata) \
         VALUES ($1,$2,NULL,$3,$4)",
    )
    .bind(Uuid::new_v4())
    .bind(job.merchant_id)
    .bind(action)
    .bind(metadata)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
