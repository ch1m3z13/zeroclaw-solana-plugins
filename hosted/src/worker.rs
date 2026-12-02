//! One bounded discovery page per lease. Progress is committed only after every
//! transaction in the page is resolved; observations are independently idempotent.
use crate::{
    chain::{RpcError, SignatureInfo, SolanaRpc, PAGE_SIZE},
    error::ApiError,
    reconciliation_store::{ReconciliationJob, ReconciliationStore},
    verification::{verify_transfer, VerifyError},
};
use zeroclaw_solana_core::network::SolanaNetwork;

#[derive(Debug)]
pub enum WorkerError {
    Database(ApiError),
    Network(RpcError),
}

impl From<ApiError> for WorkerError {
    fn from(error: ApiError) -> Self {
        Self::Database(error)
    }
}

pub struct Reconciler<R> {
    store: ReconciliationStore,
    rpc: R,
    network: SolanaNetwork,
}

impl<R: SolanaRpc> Reconciler<R> {
    pub fn new(store: ReconciliationStore, rpc: R, network: SolanaNetwork) -> Self {
        Self {
            store,
            rpc,
            network,
        }
    }

    pub async fn check_network(&self) -> Result<(), RpcError> {
        if self.rpc.genesis_hash().await? != self.network.genesis_hash() {
            return Err(RpcError::WrongNetwork);
        }
        Ok(())
    }

    /// Returns false when no job is due. The caller sleeps between idle polls.
    pub async fn run_once(&self) -> Result<bool, WorkerError> {
        let Some(job) = self.store.claim().await? else {
            return Ok(false);
        };
        if job.expected.network != self.network {
            self.store.retry(&job, "wrong_network").await?;
            return Err(WorkerError::Network(RpcError::WrongNetwork));
        }
        if let Err(error) = self.check_network().await {
            self.store
                .retry(
                    &job,
                    if error == RpcError::WrongNetwork {
                        "wrong_network"
                    } else {
                        "rpc_error"
                    },
                )
                .await?;
            return Err(WorkerError::Network(error));
        }
        if !self.store.renew(&job).await? {
            return Ok(true);
        }
        let page = match self
            .rpc
            .signatures(
                &job.expected.reference,
                job.scan_before.as_deref(),
                job.high_watermark.as_deref(),
            )
            .await
        {
            Ok(page) => page,
            Err(_) => return self.defer(&job, "rpc_error").await,
        };
        if !valid_page(&job, &page) {
            return self.defer(&job, "invalid_page").await;
        }
        if !self.store.renew(&job).await? {
            return Ok(true);
        }
        for info in &page {
            if info.err.is_some() {
                continue;
            }
            let transaction = match self.rpc.transaction(&info.signature).await {
                Ok(Some(tx)) => tx,
                Ok(None) => return self.defer(&job, "missing_transaction").await,
                Err(_) => return self.defer(&job, "rpc_error").await,
            };
            if !self.store.renew(&job).await? {
                return Ok(true);
            }
            let verified = match verify_transfer(&job.expected, &info.signature, &transaction) {
                Ok(result) => result,
                Err(error) => {
                    return self
                        .defer(
                            &job,
                            match error {
                                VerifyError::Malformed => "invalid_transaction",
                                VerifyError::Unsupported => "unsupported_transaction",
                                VerifyError::MissingBlockTime => "missing_block_time",
                            },
                        )
                        .await
                }
            };
            if let Some(transfer) = verified {
                if transfer.slot != info.slot
                    || info
                        .block_time
                        .is_some_and(|time| time != transfer.block_time.timestamp())
                {
                    return self.defer(&job, "invalid_transaction").await;
                }
                if !self.store.observe(&job, &transfer).await? {
                    return Ok(true);
                }
            }
        }
        // Preserve the first page's head until the entire older history has been
        // scanned. Arrivals during pagination are discovered in the next cycle.
        let head = job
            .scan_head
            .as_deref()
            .or_else(|| page.first().map(|entry| entry.signature.as_str()));
        let before = (page.len() == PAGE_SIZE).then(|| page.last().unwrap().signature.as_str());
        self.store.finish_page(&job, head, before).await?;
        Ok(true)
    }

    async fn defer(&self, job: &ReconciliationJob, code: &str) -> Result<bool, WorkerError> {
        self.store.retry(job, code).await?;
        Ok(true)
    }
}

fn valid_page(job: &ReconciliationJob, page: &[SignatureInfo]) -> bool {
    if page.len() > PAGE_SIZE {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    for entry in page {
        if entry.signature.len() > 88
            || entry.signature.len() < 64
            || Some(entry.signature.as_str()) == job.scan_before.as_deref()
            || Some(entry.signature.as_str()) == job.high_watermark.as_deref()
            || !seen.insert(&entry.signature)
        {
            return false;
        }
        let Ok(bytes) = bs58::decode(&entry.signature).into_vec() else {
            return false;
        };
        if bytes.len() != 64 || bs58::encode(bytes).into_string() != entry.signature {
            return false;
        }
    }
    page.windows(2).all(|pair| pair[0].slot >= pair[1].slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verification::ExpectedPayment;
    use chrono::{Duration, Utc};
    use uuid::Uuid;

    fn job() -> ReconciliationJob {
        ReconciliationJob {
            invoice_id: Uuid::new_v4(),
            merchant_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            expected: ExpectedPayment {
                reference: String::new(),
                recipient: String::new(),
                network: SolanaNetwork::Devnet,
                mint: String::new(),
                amount: 1,
                decimals: 6,
                created_at: Utc::now(),
                expires_at: Utc::now() + Duration::minutes(30),
            },
            high_watermark: None,
            scan_before: None,
            scan_head: None,
        }
    }
    fn entry(byte: u8, slot: u64) -> SignatureInfo {
        SignatureInfo {
            signature: bs58::encode([byte; 64]).into_string(),
            slot,
            err: None,
            block_time: None,
        }
    }
    #[test]
    fn pagination_rejects_duplicates_repeated_cursors_and_wrong_order() {
        let mut job = job();
        assert!(valid_page(&job, &[]));
        assert!(valid_page(
            &job,
            &[entry(1, 20), entry(2, 20), entry(3, 10)]
        ));
        assert!(!valid_page(&job, &[entry(1, 10), entry(2, 20)]));
        assert!(!valid_page(&job, &[entry(1, 20), entry(1, 20)]));
        job.scan_before = Some(entry(1, 20).signature);
        assert!(!valid_page(&job, &[entry(1, 20)]));
        job.high_watermark = Some(entry(2, 10).signature);
        assert!(!valid_page(&job, &[entry(2, 10)]));
        assert!(!valid_page(
            &job,
            &[SignatureInfo {
                signature: "invalid".into(),
                ..entry(3, 10)
            }]
        ));
    }
}
