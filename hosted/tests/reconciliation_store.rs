//! Disposable PostgreSQL only: DATABASE_URL=postgres://... cargo test -p
//! solana-payments-hosted --test reconciliation_store -- --ignored
//! Requires database/role creation privileges; worker connections use SET ROLE.
use chrono::{DateTime, Duration, Utc};
use solana_payments_hosted::{
    reconciliation_store::{ReconciliationJob, ReconciliationStore},
    verification::VerifiedTransfer,
};
use sqlx::{postgres::PgPoolOptions, Executor, PgPool};
use uuid::Uuid;

const MINT: &str = "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU";

struct Invoice {
    id: Uuid,
    merchant: Uuid,
    created: DateTime<Utc>,
    expires: DateTime<Utc>,
}

async fn invoice(pool: &PgPool, seed: u8, old: bool) -> Invoice {
    let user = Uuid::new_v4();
    let merchant = Uuid::new_v4();
    let wallet = Uuid::new_v4();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id,issuer,subject) VALUES ($1,'test',$2)")
        .bind(user)
        .bind(user.to_string())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO merchants (id,name,created_by) VALUES ($1,'Test merchant',$2)")
        .bind(merchant)
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    let address = bs58::encode([seed; 32]).into_string();
    sqlx::query(
        "INSERT INTO receiving_wallets (id,merchant_id,address,network,created_by) VALUES ($1,$2,$3,'devnet',$4)",
    )
    .bind(wallet)
    .bind(merchant)
    .bind(&address)
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    let (created, expires) = sqlx::query_as::<_, (DateTime<Utc>, DateTime<Utc>)>(
        "INSERT INTO invoices (id,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals, \
         amount_base_units,reference,policy,checkout_origin,checkout_token,idempotency_key,request_hash,created_at,expires_at) \
         VALUES ($1,$2,$3,'Test merchant',$4,'devnet',$5,6,'100',$6,'{}','https://pay.example',$7,$8,repeat('a',64), \
         date_trunc('second',clock_timestamp())-CASE WHEN $9 THEN interval '26 hours' ELSE interval '1 minute' END, \
         date_trunc('second',clock_timestamp())+CASE WHEN $9 THEN interval '-25 hours' ELSE interval '1 hour' END) \
         RETURNING created_at,expires_at",
    )
    .bind(id).bind(merchant).bind(wallet).bind(address).bind(MINT)
    .bind(bs58::encode([seed.wrapping_add(1); 32]).into_string())
    .bind(format!("{merchant}.{}", "A".repeat(43)))
    .bind(id.to_string()).bind(old).fetch_one(pool).await.unwrap();
    Invoice {
        id,
        merchant,
        created,
        expires,
    }
}

async fn worker(admin: &PgPool) -> (PgPool, String, ReconciliationStore) {
    let role = format!("reconcile_{}", Uuid::new_v4().simple());
    admin
        .execute(format!("CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS").as_str())
        .await
        .unwrap();
    for statement in [
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!(
            "GRANT SELECT ON invoices,merchants,reconciliation_jobs,payment_observations TO {role}"
        ),
        format!("GRANT INSERT ON payment_observations,audit_events TO {role}"),
        format!("GRANT UPDATE ON reconciliation_jobs TO {role}"),
        format!(
            "GRANT UPDATE(status,payment_receipt,payment_review_required) ON invoices TO {role}"
        ),
    ] {
        admin.execute(statement.as_str()).await.unwrap();
    }
    let set_role = format!("SET ROLE {role}");
    let pool = PgPoolOptions::new().max_connections(4).after_connect(move |connection, _| {
        let set_role = set_role.clone();
        Box::pin(async move {
            connection.execute(set_role.as_str()).await?;
            // Deliberately poison the pooled defaults: every store transaction
            // must override these before touching tenant tables.
            connection.execute("SELECT set_config('app.worker','false',false),set_config('app.operator','true',false),set_config('app.merchant_id','ffffffff-ffff-ffff-ffff-ffffffffffff',false),set_config('app.user_id','ffffffff-ffff-ffff-ffff-ffffffffffff',false)").await?;
            Ok(())
        })
    }).connect_with(admin.connect_options().as_ref().clone()).await.unwrap();
    let store = ReconciliationStore::new(pool.clone());
    store.check_runtime_role().await.unwrap();
    (pool, role, store)
}

async fn cleanup(admin: &PgPool, pool: PgPool, role: &str) {
    pool.close().await;
    admin
        .execute(format!("DROP OWNED BY {role}").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("DROP ROLE {role}").as_str())
        .await
        .unwrap();
}

fn transfer(invoice: &Invoice, seed: u8, amount: u64, late: bool) -> VerifiedTransfer {
    VerifiedTransfer {
        signature: bs58::encode([seed; 64]).into_string(),
        transfer_index: "outer:0".into(),
        slot: 42,
        block_time: if late {
            invoice.expires + Duration::seconds(1)
        } else {
            invoice.created + Duration::seconds(1)
        },
        amount,
        late,
    }
}

async fn state(pool: &PgPool, invoice: &Invoice) -> (String, Option<serde_json::Value>, bool) {
    sqlx::query_as(
        "SELECT status,payment_receipt,payment_review_required FROM invoices WHERE id=$1",
    )
    .bind(invoice.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn expire_lease(pool: &PgPool, job: &ReconciliationJob) {
    sqlx::query("UPDATE reconciliation_jobs SET lease_until=clock_timestamp()-interval '1 second',run_at=clock_timestamp() WHERE invoice_id=$1")
        .bind(job.invoice_id).execute(pool).await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database and role creation"]
async fn expired_and_reclaimed_leases_fence_every_mutation(admin: PgPool) {
    let invoice = invoice(&admin, 1, false).await;
    let (pool, role, store) = worker(&admin).await;
    assert!(ReconciliationStore::new(admin.clone())
        .check_runtime_role()
        .await
        .is_err());
    let stale = store.claim().await.unwrap().unwrap();
    assert_eq!(stale.invoice_id, invoice.id);
    assert_eq!(stale.merchant_id, invoice.merchant);
    assert_eq!(stale.expected.amount, 100);
    assert!(store.claim().await.unwrap().is_none());
    assert!(store.renew(&stale).await.unwrap());
    let seconds: f64 = sqlx::query_scalar("SELECT extract(epoch FROM lease_until-clock_timestamp())::double precision FROM reconciliation_jobs WHERE invoice_id=$1")
        .bind(invoice.id).fetch_one(&admin).await.unwrap();
    assert!((55.0..=60.0).contains(&seconds));
    expire_lease(&admin, &stale).await;
    let evidence = transfer(&invoice, 1, 100, false);
    assert!(!store.renew(&stale).await.unwrap());
    assert!(!store.observe(&stale, &evidence).await.unwrap());
    assert!(!store.finish_page(&stale, None, None).await.unwrap());
    assert!(!store.retry(&stale, "rpc_error").await.unwrap());
    let current = store.claim().await.unwrap().unwrap();
    assert_ne!(current.lease_token, stale.lease_token);
    assert!(!store.observe(&stale, &evidence).await.unwrap());
    assert!(!store
        .finish_page(&stale, Some(&evidence.signature), None)
        .await
        .unwrap());
    assert!(!store.retry(&stale, "invalid_page").await.unwrap());
    assert!(store.observe(&current, &evidence).await.unwrap());
    assert_eq!(state(&admin, &invoice).await.0, "paid");
    let attempts: i64 =
        sqlx::query_scalar("SELECT attempts FROM reconciliation_jobs WHERE invoice_id=$1")
            .bind(invoice.id)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(attempts, 2);
    cleanup(&admin, pool, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database and role creation"]
async fn evidence_is_global_idempotent_and_first_receipt_is_retained(admin: PgPool) {
    let first = invoice(&admin, 3, false).await;
    let (pool, role, store) = worker(&admin).await;
    let job = store.claim().await.unwrap().unwrap();
    let underpaid = transfer(&first, 2, 1, false);
    assert!(store.observe(&job, &underpaid).await.unwrap());
    assert_eq!(state(&admin, &first).await, ("pending".into(), None, false));
    let late = transfer(&first, 3, 100, true);
    assert!(store.observe(&job, &late).await.unwrap());
    assert_eq!(
        state(&admin, &first).await,
        ("review_required".into(), None, true)
    );
    let paid = transfer(&first, 4, 100, false);
    assert!(store.observe(&job, &paid).await.unwrap());
    let settled = state(&admin, &first).await;
    assert_eq!(settled.0, "paid");
    assert!(settled.2);
    assert_eq!(settled.1.as_ref().unwrap()["signature"], paid.signature);
    assert_eq!(settled.1.as_ref().unwrap()["finalized"], true);
    assert!(store.observe(&job, &paid).await.unwrap());
    let extra = transfer(&first, 5, u64::MAX, false);
    assert!(store.observe(&job, &extra).await.unwrap());
    assert_eq!(state(&admin, &first).await, settled);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_observations")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(count, 4);
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_events ORDER BY created_at,id")
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(
        actions
            .iter()
            .filter(|v| v.as_str() == "invoice.paid")
            .count(),
        1
    );
    assert_eq!(
        actions
            .iter()
            .filter(|v| v.as_str() == "payment.observed")
            .count(),
        3
    );
    let safe: bool = sqlx::query_scalar("SELECT bool_and(actor_user_id IS NULL AND NOT metadata ? 'checkout_token' AND NOT metadata ? 'rpc_body') FROM audit_events").fetch_one(&admin).await.unwrap();
    assert!(safe);
    // Different tenant/reference, identical finalized transfer: never credit it.
    let second = invoice(&admin, 5, false).await;
    let other = store.claim().await.unwrap().unwrap();
    assert_eq!(other.invoice_id, second.id);
    assert!(store.observe(&other, &paid).await.unwrap());
    assert_eq!(
        state(&admin, &second).await,
        ("pending".into(), None, false)
    );
    // A clean exact payment has no review flag until a genuinely new payment.
    let exact = transfer(&second, 6, 100, false);
    assert!(store.observe(&other, &exact).await.unwrap());
    assert!(!state(&admin, &second).await.2);
    assert!(store.observe(&other, &exact).await.unwrap());
    assert!(!state(&admin, &second).await.2);
    assert!(store
        .observe(&other, &transfer(&second, 7, 1, false))
        .await
        .unwrap());
    assert!(state(&admin, &second).await.2);
    // Invalid evidence must not enter the immutable log.
    let mut invalid = transfer(&second, 8, 100, false);
    invalid.slot = u64::MAX;
    assert!(store.observe(&other, &invalid).await.is_err());
    cleanup(&admin, pool, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database and role creation"]
async fn page_progress_retry_and_retention_survive_reclaims(admin: PgPool) {
    let old = invoice(&admin, 7, true).await;
    let (pool, role, store) = worker(&admin).await;
    let job = store.claim().await.unwrap().unwrap();
    let head = bs58::encode([9u8; 64]).into_string();
    let before = bs58::encode([10u8; 64]).into_string();
    assert!(store
        .finish_page(&job, Some(&head), Some(&before))
        .await
        .unwrap());
    let page = store.claim().await.unwrap().unwrap();
    assert_eq!(page.scan_head.as_deref(), Some(head.as_str()));
    assert_eq!(page.scan_before.as_deref(), Some(before.as_str()));
    assert_eq!(page.high_watermark, None);
    assert!(store.retry(&page, "rpc_error").await.unwrap());
    let (failures, error, delay): (i32, Option<String>, f64) = sqlx::query_as("SELECT failures,last_error,extract(epoch FROM run_at-clock_timestamp())::double precision FROM reconciliation_jobs WHERE invoice_id=$1")
        .bind(old.id).fetch_one(&admin).await.unwrap();
    assert_eq!(failures, 1);
    assert_eq!(error.as_deref(), Some("rpc_error"));
    assert!((0.0..=5.0).contains(&delay));
    sqlx::query("UPDATE reconciliation_jobs SET run_at=clock_timestamp(),failures=2147483647 WHERE invoice_id=$1")
        .bind(old.id).execute(&admin).await.unwrap();
    let retried = store.claim().await.unwrap().unwrap();
    assert_eq!(retried.scan_before, page.scan_before);
    assert!(store
        .retry(&retried, "https://secret.invalid/rpc")
        .await
        .is_err());
    assert!(store.retry(&retried, "missing_block_time").await.unwrap());
    let delay: f64 = sqlx::query_scalar("SELECT extract(epoch FROM run_at-clock_timestamp())::double precision FROM reconciliation_jobs WHERE invoice_id=$1")
        .bind(old.id).fetch_one(&admin).await.unwrap();
    assert!((295.0..=300.0).contains(&delay));
    sqlx::query("UPDATE reconciliation_jobs SET run_at=clock_timestamp() WHERE invoice_id=$1")
        .bind(old.id)
        .execute(&admin)
        .await
        .unwrap();
    let final_page = store.claim().await.unwrap().unwrap();
    // Retention does not stop observation just because an old invoice is paid.
    assert!(store
        .observe(&final_page, &transfer(&old, 11, 101, false))
        .await
        .unwrap());
    assert_eq!(state(&admin, &old).await.0, "paid");
    assert!(state(&admin, &old).await.2);
    assert!(store
        .finish_page(&final_page, Some(&before), None)
        .await
        .unwrap());
    let (complete, watermark, before, head, checked): (bool, Option<String>, Option<String>, Option<String>, bool) =
        sqlx::query_as("SELECT complete,high_watermark,scan_before,scan_head,last_checked_at IS NOT NULL FROM reconciliation_jobs WHERE invoice_id=$1")
        .bind(old.id).fetch_one(&admin).await.unwrap();
    assert!(complete && checked);
    assert_eq!(
        watermark.as_deref(),
        Some(page.scan_head.as_deref().unwrap())
    );
    assert!(before.is_none() && head.is_none());
    assert!(store.claim().await.unwrap().is_none());
    assert!(!store.renew(&final_page).await.unwrap());
    cleanup(&admin, pool, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database and role creation"]
async fn rls_immutable_history_and_audit_failure_are_atomic(admin: PgPool) {
    let invoice = invoice(&admin, 9, false).await;
    let (pool, role, store) = worker(&admin).await;
    let job = store.claim().await.unwrap().unwrap();
    let paid = transfer(&invoice, 12, 100, false);
    admin
        .execute(format!("REVOKE INSERT ON audit_events FROM {role}").as_str())
        .await
        .unwrap();
    let error = store.observe(&job, &paid).await.unwrap_err();
    assert_eq!(error.code, "internal_error");
    assert_eq!(state(&admin, &invoice).await.0, "pending");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_observations")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(count, 0);
    admin
        .execute(format!("GRANT INSERT ON audit_events TO {role}").as_str())
        .await
        .unwrap();
    assert!(store.observe(&job, &paid).await.unwrap());
    let mut tx = pool.begin().await.unwrap();
    tx.execute("SELECT set_config('app.worker','false',true),set_config('app.operator','false',true),set_config('app.merchant_id','',true),set_config('app.user_id','',true)").await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM invoices")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_observations")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM reconciliation_jobs")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    sqlx::query("SELECT set_config('app.merchant_id',$1,true)")
        .bind(invoice.merchant.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM payment_observations")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 1);
    tx.rollback().await.unwrap();
    // The trigger also protects history against a mistakenly over-granted role.
    for statement in [
        "UPDATE invoices SET amount_base_units='101'",
        "UPDATE invoices SET status='expired'",
        "UPDATE invoices SET payment_receipt=NULL",
        "DELETE FROM invoices",
        "UPDATE payment_observations SET amount_base_units='101'",
        "DELETE FROM payment_observations",
    ] {
        let result = admin.execute(statement).await;
        assert!(result.is_err(), "unexpected mutation: {statement}");
    }
    cleanup(&admin, pool, &role).await;
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL with database and role creation"]
async fn backfill_restores_context_and_tenant_trigger_needs_no_queue_grant(admin: PgPool) {
    for migration in [
        include_str!("../migrations/0001_onboarding.sql"),
        include_str!("../migrations/0002_wallets.sql"),
        include_str!("../migrations/0003_invoices.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&admin).await.unwrap();
    }
    let old = invoice(&admin, 11, true).await;
    let mut tx = admin.begin().await.unwrap();
    tx.execute("SELECT set_config('app.operator','false',true),set_config('app.worker','false',true),set_config('app.merchant_id','',true)").await.unwrap();
    sqlx::raw_sql(include_str!("../migrations/0004_reconciliation.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    let restored: String = sqlx::query_scalar("SELECT current_setting('app.operator')")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(restored, "false");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM reconciliation_jobs WHERE invoice_id=$1")
            .bind(old.id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(count, 1);
    tx.commit().await.unwrap();
    let (pool, role, _) = worker(&admin).await;
    let owner = format!("queue_owner_{}", Uuid::new_v4().simple());
    admin
        .execute(format!("CREATE ROLE {owner} NOLOGIN NOSUPERUSER NOBYPASSRLS").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("GRANT USAGE ON SCHEMA public TO {owner}").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("ALTER TABLE reconciliation_jobs OWNER TO {owner}").as_str())
        .await
        .unwrap();
    admin
        .execute(
            format!("ALTER FUNCTION enqueue_invoice_reconciliation() OWNER TO {owner}").as_str(),
        )
        .await
        .unwrap();
    // Reuse this restricted role as an HTTP role, with no queue grants at all.
    admin
        .execute(format!("REVOKE ALL ON reconciliation_jobs FROM {role}").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("GRANT INSERT ON invoices TO {role}").as_str())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.worker','false',true),set_config('app.operator','false',true),set_config('app.merchant_id',$1,true),set_config('app.user_id','',true)")
        .bind(old.merchant.to_string()).execute(&mut *tx).await.unwrap();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO invoices (id,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,amount_base_units,reference,policy,checkout_origin,checkout_token,idempotency_key,request_hash,created_at,expires_at) \
        SELECT $2,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,amount_base_units,$3,policy,checkout_origin,$4,$5,request_hash,created_at,expires_at FROM invoices WHERE id=$1")
        .bind(old.id).bind(id).bind(bs58::encode([33u8; 32]).into_string())
        .bind(format!("{}.{}",old.merchant,"B".repeat(43))).bind(id.to_string()).execute(&mut *tx).await.unwrap();
    let has_grants: bool = sqlx::query_scalar("SELECT has_table_privilege('reconciliation_jobs','INSERT') OR has_table_privilege('reconciliation_jobs','SELECT')")
        .fetch_one(&mut *tx).await.unwrap();
    assert!(!has_grants);
    let worker: String = sqlx::query_scalar("SELECT current_setting('app.worker')")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(worker, "false");
    tx.commit().await.unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM reconciliation_jobs WHERE invoice_id=$1")
            .bind(id)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(count, 1);
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.worker','false',true),set_config('app.operator','false',true),set_config('app.merchant_id',$1,true)")
        .bind(old.merchant.to_string()).execute(&mut *tx).await.unwrap();
    // No worker flag: even invoice UPDATE grants cannot authorize settlement.
    let result = sqlx::query("UPDATE invoices SET status='review_required' WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await;
    assert!(result.is_err());
    tx.rollback().await.unwrap();
    // Restore ownership using the actual migration administrator, not a role
    // name assumed by production code or deployments.
    let admin_role: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&admin)
        .await
        .unwrap();
    let quoted_admin = admin_role.replace('"', "\"\"");
    admin
        .execute(format!("ALTER TABLE reconciliation_jobs OWNER TO \"{quoted_admin}\"").as_str())
        .await
        .unwrap();
    admin
        .execute(
            format!("ALTER FUNCTION enqueue_invoice_reconciliation() OWNER TO \"{quoted_admin}\"")
                .as_str(),
        )
        .await
        .unwrap();
    cleanup(&admin, pool, &role).await;
    admin
        .execute(format!("DROP OWNED BY {owner}").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("DROP ROLE {owner}").as_str())
        .await
        .unwrap();
}
