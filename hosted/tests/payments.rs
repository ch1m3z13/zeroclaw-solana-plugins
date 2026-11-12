//! Run only against a disposable PostgreSQL administrator connection:
//! DATABASE_URL=postgres://... cargo test -p solana-payments-hosted --test payments -- --ignored
//! Each test migrates an isolated database and temporarily creates a restricted role.
use axum::http::StatusCode;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use solana_payments_hosted::{
    auth::Identity,
    invoice::{Invoice, InvoiceActor, InvoiceInput},
    model::{KeyScope, ReviewDecision},
    store::Store,
    wallet::VerifiedWallet,
};
use sqlx::{postgres::PgPoolOptions, Executor, PgPool, Postgres};
use uuid::Uuid;

const ORIGIN: &str = "https://pay.example";
const MINT: &str = "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU";

fn identity(subject: &str) -> Identity {
    Identity {
        issuer: "https://issuer.example/".into(),
        subject: subject.into(),
        operator: false,
    }
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn address(key: &SigningKey) -> String {
    bs58::encode(key.verifying_key().to_bytes()).into_string()
}

fn sign(key: &SigningKey, message: &str) -> String {
    bs58::encode(key.sign(message.as_bytes()).to_bytes()).into_string()
}

fn input(amount: &str) -> InvoiceInput {
    InvoiceInput {
        amount: amount.into(),
        description: Some(" Test purchase ".into()),
        external_id: Some(" private-order-123 ".into()),
    }
}

fn capability(invoice: &Invoice) -> &str {
    invoice
        .checkout_url
        .strip_prefix("https://pay.example/v1/checkout/")
        .unwrap()
}

async fn runtime_pool(admin: &PgPool) -> (PgPool, String) {
    let role = format!("payments_{}", Uuid::new_v4().simple());
    // Only locally generated UUID characters enter these SQL identifiers.
    admin
        .execute(format!("CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS").as_str())
        .await
        .unwrap();
    for statement in [
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!("GRANT SELECT, INSERT, UPDATE ON users, merchants, api_keys TO {role}"),
        format!("GRANT SELECT, INSERT ON memberships TO {role}"),
        format!("GRANT INSERT ON audit_events TO {role}"),
        format!("GRANT SELECT, INSERT, UPDATE ON wallet_challenges, receiving_wallets TO {role}"),
        format!("GRANT SELECT, INSERT ON invoices TO {role}"),
    ] {
        admin.execute(statement.as_str()).await.unwrap();
    }
    let set_role = format!("SET ROLE {role}");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |connection, _| {
            let statement = set_role.clone();
            Box::pin(async move {
                connection.execute(statement.as_str()).await?;
                Ok(())
            })
        })
        .connect_with(admin.connect_options().as_ref().clone())
        .await
        .unwrap();
    let store = Store::new(pool.clone());
    store.check_runtime_role().await.unwrap();
    store.ready().await.unwrap();
    (pool, role)
}

async fn cleanup(admin: &PgPool, runtime: PgPool, role: &str) {
    runtime.close().await;
    admin
        .execute(format!("DROP OWNED BY {role}").as_str())
        .await
        .unwrap();
    admin
        .execute(format!("DROP ROLE {role}").as_str())
        .await
        .unwrap();
}

async fn verify(store: &Store, owner: &Identity, merchant: Uuid, seed: u8) -> VerifiedWallet {
    let key = key(seed);
    let challenge = store
        .create_wallet_challenge(owner, ORIGIN, merchant, &address(&key))
        .await
        .unwrap();
    store
        .verify_wallet(
            owner,
            ORIGIN,
            merchant,
            challenge.id,
            &sign(&key, &challenge.message),
        )
        .await
        .unwrap()
}

async fn approve(store: &Store, owner: &Identity, merchant: Uuid) -> Identity {
    let mut reviewer = identity("independent-reviewer");
    reviewer.operator = true;
    store.request_approval(owner, merchant).await.unwrap();
    store
        .review(
            &reviewer,
            merchant,
            ReviewDecision::Approve,
            "Reviewed independently",
        )
        .await
        .unwrap();
    reviewer
}

fn assert_sqlstate(error: sqlx::Error, expected: &str) {
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some(expected)
    );
}

// INSERT SELECT creates a distinct fixture, never mutating an immutable invoice.
// The full wallet snapshot is retained so changing only the tenant tests the composite FK.
async fn copy_invoice<'e, E: Executor<'e, Database = Postgres>>(
    executor: E,
    source: &Invoice,
    merchant: Uuid,
    units: &str,
    expired: bool,
) -> Result<(Uuid, String), sqlx::Error> {
    let id = Uuid::new_v4();
    let mut entropy = [0u8; 32];
    entropy[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    entropy[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    let token = format!("{merchant}.{}", URL_SAFE_NO_PAD.encode(entropy));
    sqlx::query(
        "INSERT INTO invoices \
         (id,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,\
          amount_base_units,reference,description,external_id,status,policy,checkout_origin,\
          checkout_token,idempotency_key,request_hash,created_at,expires_at) \
         SELECT $2,$3,wallet_id,merchant_name,recipient,network,mint,decimals,\
          $4,$5,description,external_id,'pending',policy,checkout_origin,$6,$7,request_hash,\
          CASE WHEN $8 THEN now()-interval '2 hours' ELSE created_at END,\
          CASE WHEN $8 THEN now()-interval '1 hour' ELSE expires_at END \
         FROM invoices WHERE id=$1",
    )
    .bind(source.id)
    .bind(id)
    .bind(merchant)
    .bind(units)
    .bind(bs58::encode(entropy).into_string())
    .bind(&token)
    .bind(format!("fixture-{id}"))
    .bind(expired)
    .execute(executor)
    .await?;
    Ok((id, token))
}

async fn wait_for_merchant_lock(
    admin: &PgPool,
    expected: usize,
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            // Each poll is a separate transaction so the statistics snapshot refreshes.
            let starts: Vec<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
                "SELECT xact_start FROM pg_stat_activity \
                 WHERE datname=current_database() AND state='active' \
                 AND wait_event_type='Lock' \
                 AND query='SELECT * FROM merchants WHERE id=$1 FOR UPDATE'",
            )
            .fetch_all(admin)
            .await
            .unwrap();
            if starts.len() == expected {
                if let Some(expiry) = expires_at {
                    assert!(
                        starts.iter().all(|start| *start < expiry),
                        "both invoice transactions must start before fixture expiry"
                    );
                }
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("store requests did not reach the merchant row lock within five seconds");
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn wallet_proofs_bind_context_expire_and_switch_only_after_verification(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    let alice = identity("alice");
    let bob = identity("bob");
    let a = store.create_merchant(&alice, "Alice shop").await.unwrap();
    let b = store.create_merchant(&bob, "Bob shop").await.unwrap();
    // Bob is also an owner of A: cross-caller rejection must not just be membership denial.
    sqlx::query("INSERT INTO memberships (merchant_id,user_id,role) SELECT $1,created_by,'owner' FROM merchants WHERE id=$2")
        .bind(a.id).bind(b.id).execute(&admin).await.unwrap();
    let signing = key(7);
    let challenge = store
        .create_wallet_challenge(&alice, ORIGIN, a.id, &address(&signing))
        .await
        .unwrap();
    let signature = sign(&signing, &challenge.message);
    for bad_signature in [
        sign(
            &signing,
            &challenge
                .message
                .replace("Network: devnet", "Network: mainnet-beta"),
        ),
        sign(&key(8), &challenge.message),
    ] {
        assert_eq!(
            store
                .verify_wallet(&alice, ORIGIN, a.id, challenge.id, &bad_signature)
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        store
            .verify_wallet(&bob, ORIGIN, b.id, challenge.id, &signature)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        store
            .verify_wallet(&bob, ORIGIN, a.id, challenge.id, &signature)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        store
            .verify_wallet(
                &alice,
                "https://pay.example:444",
                a.id,
                challenge.id,
                &signature
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert!(store.wallets(&alice, a.id, None).await.unwrap().is_empty());

    let first = store
        .verify_wallet(&alice, ORIGIN, a.id, challenge.id, &signature)
        .await
        .unwrap();
    assert!(first.is_default);
    assert_eq!(first.address, address(&signing));
    assert_eq!(
        store
            .verify_wallet(&alice, ORIGIN, a.id, challenge.id, &signature)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );

    let expired = store
        .create_wallet_challenge(&alice, ORIGIN, a.id, &address(&key(8)))
        .await
        .unwrap();
    sqlx::query("UPDATE wallet_challenges SET issued_at=now()-interval '10 minutes', expires_at=now()-interval '5 minutes' WHERE id=$1")
        .bind(expired.id).execute(&admin).await.unwrap();
    assert_eq!(
        store
            .verify_wallet(
                &alice,
                ORIGIN,
                a.id,
                expired.id,
                &sign(&key(8), &expired.message)
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );
    let stale = store
        .create_wallet_challenge(&alice, ORIGIN, a.id, &address(&key(8)))
        .await
        .unwrap();
    let latest = store
        .create_wallet_challenge(&alice, ORIGIN, a.id, &address(&key(9)))
        .await
        .unwrap();
    assert_ne!(stale.id, latest.id);
    assert_ne!(stale.message, latest.message);
    assert_eq!(
        store
            .verify_wallet(
                &alice,
                ORIGIN,
                a.id,
                stale.id,
                &sign(&key(8), &stale.message)
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );
    let before = store.wallets(&alice, a.id, None).await.unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].id, first.id);
    assert!(before[0].is_default);
    let second = store
        .verify_wallet(
            &alice,
            ORIGIN,
            a.id,
            latest.id,
            &sign(&key(9), &latest.message),
        )
        .await
        .unwrap();
    let wallets = store.wallets(&alice, a.id, None).await.unwrap();
    assert_eq!(wallets.len(), 2);
    assert_eq!(wallets.iter().filter(|w| w.is_default).count(), 1);
    assert!(wallets.iter().any(|w| w.id == second.id && w.is_default));
    assert!(wallets.iter().any(|w| w.id == first.id && !w.is_default));
    // Re-verifying a historical address switches the default without duplicating it.
    assert_eq!(verify(&store, &alice, a.id, 7).await.id, first.id);
    let wallets = store.wallets(&alice, a.id, None).await.unwrap();
    assert_eq!(wallets.len(), 2);
    assert_eq!(wallets.iter().filter(|w| w.is_default).count(), 1);
    assert!(wallets.iter().any(|w| w.id == first.id && w.is_default));
    assert!(store.wallets(&bob, b.id, None).await.unwrap().is_empty());
    cleanup(&admin, runtime, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn invoices_are_exact_idempotent_concurrent_and_keep_the_original_receiver(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    let owner = identity("owner");
    let other = identity("other");
    let a = store.create_merchant(&owner, "Shop A").await.unwrap();
    let b = store.create_merchant(&other, "Shop B").await.unwrap();
    assert_eq!(
        store
            .create_invoice(
                InvoiceActor::User(&owner, a.id),
                ORIGIN,
                "no-wallet",
                input("1")
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );
    let old_wallet = verify(&store, &owner, a.id, 11).await;
    verify(&store, &other, b.id, 12).await;
    for (index, (amount, units, canonical)) in [
        ("0.000001", "1", "0.000001"),
        ("1.230000", "1230000", "1.23"),
        ("9007199254.740993", "9007199254740993", "9007199254.740993"),
        (
            "9223372036854.775808",
            "9223372036854775808",
            "9223372036854.775808",
        ),
        (
            "18446744073709.551615",
            "18446744073709551615",
            "18446744073709.551615",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let invoice = store
            .create_invoice(
                InvoiceActor::User(&owner, a.id),
                ORIGIN,
                &format!("amount-{index}"),
                input(amount),
            )
            .await
            .unwrap()
            .invoice;
        assert_eq!(invoice.amount_base_units, units);
        assert_eq!(invoice.amount, canonical);
        assert_eq!(invoice.status, "pending");
        assert_eq!(invoice.network, "devnet");
        assert_eq!(invoice.decimals, 6);
        assert_eq!(invoice.mint, MINT);
        assert!(invoice.test_mode);
        assert!(invoice.settlement_verification_enabled);
        assert!(invoice.payment_receipt.is_none());
        assert_eq!(
            invoice.solana_pay_url.as_deref(),
            Some(
                format!(
                    "solana:{}?amount={canonical}&spl-token={MINT}&reference={}",
                    old_wallet.address, invoice.reference
                )
                .as_str()
            )
        );
        let read = store
            .invoice(InvoiceActor::User(&owner, a.id), invoice.id)
            .await
            .unwrap();
        assert_eq!(read.amount_base_units, units);
    }
    for amount in [
        "0",
        "0.000000",
        "-1",
        "+1",
        "1e3",
        "NaN",
        "0.0000001",
        "18446744073709.551616",
        "18446744073709551616",
        "9999999999999999999999999999999999999999",
    ] {
        assert_eq!(
            store
                .create_invoice(
                    InvoiceActor::User(&owner, a.id),
                    ORIGIN,
                    "invalid",
                    input(amount)
                )
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::BAD_REQUEST,
            "amount {amount}"
        );
    }
    let created = store
        .create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "shared-key",
            input("1.230000"),
        )
        .await
        .unwrap();
    assert!(created.created);
    let original = created.invoice;
    let mut canonical = input("1.23");
    canonical.description = Some("Test purchase".into());
    canonical.external_id = Some("private-order-123".into());
    let replay = store
        .create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "shared-key",
            canonical.clone(),
        )
        .await
        .unwrap();
    assert!(!replay.created);
    assert_eq!(replay.invoice.id, original.id);
    assert_eq!(replay.invoice.reference, original.reference);
    assert_eq!(replay.invoice.checkout_url, original.checkout_url);
    for changed in [
        InvoiceInput {
            amount: "1.24".into(),
            ..canonical.clone()
        },
        InvoiceInput {
            description: Some("different".into()),
            ..canonical.clone()
        },
        InvoiceInput {
            external_id: Some("different".into()),
            ..canonical.clone()
        },
    ] {
        assert_eq!(
            store
                .create_invoice(
                    InvoiceActor::User(&owner, a.id),
                    ORIGIN,
                    "shared-key",
                    changed
                )
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::CONFLICT
        );
    }
    let (left, right) = tokio::join!(
        store.create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "concurrent",
            input("2")
        ),
        store.create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "concurrent",
            input("2")
        ),
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_ne!(left.created, right.created);
    assert_eq!(left.invoice.id, right.invoice.id);
    assert_eq!(left.invoice.reference, right.invoice.reference);
    assert_eq!(left.invoice.checkout_url, right.invoice.checkout_url);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM invoices WHERE merchant_id=$1 AND idempotency_key='concurrent'",
    )
    .bind(a.id)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(count, 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action='invoice.created' AND metadata->>'invoice_id'=$1")
        .bind(left.invoice.id.to_string()).fetch_one(&admin).await.unwrap();
    assert_eq!(count, 1);

    let new_wallet = verify(&store, &owner, a.id, 13).await;
    let replay = store
        .create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "shared-key",
            canonical,
        )
        .await
        .unwrap();
    assert!(!replay.created);
    assert_eq!(replay.invoice.id, original.id);
    assert_eq!(replay.invoice.wallet_id, old_wallet.id);
    assert_eq!(replay.invoice.recipient, old_wallet.address);
    assert_eq!(replay.invoice.reference, original.reference);
    assert_eq!(replay.invoice.checkout_url, original.checkout_url);
    assert_eq!(replay.invoice.policy, original.policy);
    let fresh = store
        .create_invoice(
            InvoiceActor::User(&owner, a.id),
            ORIGIN,
            "new-wallet",
            input("1.23"),
        )
        .await
        .unwrap()
        .invoice;
    assert_eq!(fresh.wallet_id, new_wallet.id);
    assert_eq!(fresh.recipient, new_wallet.address);
    let old_read = store
        .invoice(InvoiceActor::User(&owner, a.id), original.id)
        .await
        .unwrap();
    assert_eq!(old_read.recipient, old_wallet.address);
    let tenant_b = store
        .create_invoice(
            InvoiceActor::User(&other, b.id),
            ORIGIN,
            "shared-key",
            input("1.23"),
        )
        .await
        .unwrap();
    assert!(tenant_b.created);
    assert_ne!(tenant_b.invoice.id, original.id);
    assert_ne!(tenant_b.invoice.reference, original.reference);
    assert_ne!(tenant_b.invoice.checkout_url, original.checkout_url);
    assert_eq!(
        store
            .invoice(InvoiceActor::User(&other, b.id), original.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    let b_list = store
        .invoices(InvoiceActor::User(&other, b.id), None)
        .await
        .unwrap();
    assert_eq!(b_list.len(), 1);
    assert_eq!(b_list[0].id, tenant_b.invoice.id);
    cleanup(&admin, runtime, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn key_scopes_capabilities_expiry_and_suspension_do_not_claim_settlement(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    let owner = identity("owner");
    let merchant = store.create_merchant(&owner, "Public shop").await.unwrap();
    verify(&store, &owner, merchant.id, 21).await;
    let reviewer = approve(&store, &owner, merchant.id).await;
    let read = store
        .issue_key(&owner, merchant.id, "reader", KeyScope::Read)
        .await
        .unwrap();
    let write = store
        .issue_key(&owner, merchant.id, "writer", KeyScope::Write)
        .await
        .unwrap();
    assert_eq!(
        store
            .create_invoice(
                InvoiceActor::ApiKey(&read.token),
                ORIGIN,
                "read-denied",
                input("3")
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    let invoice = store
        .create_invoice(
            InvoiceActor::ApiKey(&write.token),
            ORIGIN,
            "key-created",
            input("3"),
        )
        .await
        .unwrap()
        .invoice;
    assert_eq!(
        store
            .invoice(InvoiceActor::ApiKey(&read.token), invoice.id)
            .await
            .unwrap()
            .id,
        invoice.id
    );
    assert_eq!(
        store
            .invoice(InvoiceActor::ApiKey(&write.token), invoice.id)
            .await
            .unwrap()
            .id,
        invoice.id
    );
    assert_eq!(
        store
            .invoices(InvoiceActor::ApiKey(&read.token), None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .create_invoice(
                InvoiceActor::ApiKey(&read.token),
                ORIGIN,
                "key-created",
                input("3")
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );

    let token = capability(&invoice);
    let public = store.public_checkout(token).await.unwrap();
    assert_eq!(public.merchant_name, "Public shop");
    assert_eq!(public.reference, invoice.reference);
    assert_eq!(public.recipient, invoice.recipient);
    assert_eq!(public.status, "pending");
    assert!(public.solana_pay_url.is_some());
    assert!(public.test_mode);
    assert!(public.settlement_verification_enabled);
    assert!(public.payment_receipt.is_none());
    let public_json = serde_json::to_value(&public).unwrap();
    let allowed = [
        "merchant_name",
        "recipient",
        "network",
        "mint",
        "decimals",
        "amount_base_units",
        "amount",
        "reference",
        "description",
        "status",
        "expires_at",
        "payment_receipt",
        "payment_review_required",
        "solana_pay_url",
        "test_mode",
        "settlement_verification_enabled",
        "warning",
    ];
    assert_eq!(public_json.as_object().unwrap().len(), allowed.len());
    assert!(public_json
        .as_object()
        .unwrap()
        .keys()
        .all(|field| allowed.contains(&field.as_str())));
    let serialized = public_json.to_string();
    for secret in [
        token,
        read.token.as_str(),
        write.token.as_str(),
        "private-order-123",
    ] {
        assert!(!serialized.contains(secret));
    }
    let (tenant, secret) = token.split_once('.').unwrap();
    let tampered_secret = format!(
        "{tenant}.{}{}",
        if secret.starts_with('A') { "B" } else { "A" },
        &secret[1..]
    );
    let other = store
        .create_merchant(&identity("other"), "Other shop")
        .await
        .unwrap();
    for unknown in [
        "not-a-capability".to_owned(),
        format!("{tenant}.{}", URL_SAFE_NO_PAD.encode([0u8; 32])),
        tampered_secret,
        format!("{}.{secret}", other.id),
        format!("{}.{secret}", Uuid::new_v4()),
    ] {
        assert_eq!(
            store.public_checkout(&unknown).await.err().unwrap().status,
            StatusCode::NOT_FOUND
        );
    }

    let (expired_id, expired_token) = copy_invoice(&admin, &invoice, merchant.id, "3000000", true)
        .await
        .unwrap();
    let expired = store
        .invoice(InvoiceActor::ApiKey(&read.token), expired_id)
        .await
        .unwrap();
    assert_eq!(expired.status, "expired");
    assert!(expired.solana_pay_url.is_none());
    assert!(expired.test_mode);
    assert!(expired.settlement_verification_enabled);
    assert!(expired.payment_receipt.is_none());
    let replay = store
        .create_invoice(
            InvoiceActor::ApiKey(&write.token),
            ORIGIN,
            &format!("fixture-{expired_id}"),
            input("3"),
        )
        .await
        .unwrap();
    assert!(!replay.created);
    assert_eq!(replay.invoice.id, expired.id);
    assert_eq!(replay.invoice.reference, expired.reference);
    assert_eq!(replay.invoice.checkout_url, expired.checkout_url);
    assert_eq!(replay.invoice.status, "expired");
    assert!(replay.invoice.solana_pay_url.is_none());
    let public = store.public_checkout(&expired_token).await.unwrap();
    assert_eq!(public.status, "expired");
    assert!(public.solana_pay_url.is_none());
    assert!(store
        .invoices(InvoiceActor::ApiKey(&read.token), None)
        .await
        .unwrap()
        .iter()
        .all(|i| i.status != "paid" && (i.id != expired_id || i.solana_pay_url.is_none())));
    let stored_status: String = sqlx::query_scalar("SELECT status FROM invoices WHERE id=$1")
        .bind(expired_id)
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(
        stored_status, "pending",
        "expiry must not need runtime UPDATE privileges"
    );

    store
        .revoke_key(&owner, merchant.id, write.key.id)
        .await
        .unwrap();
    assert_eq!(
        store
            .invoice(InvoiceActor::ApiKey(&write.token), invoice.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        store
            .create_invoice(
                InvoiceActor::ApiKey(&write.token),
                ORIGIN,
                "key-created",
                input("3")
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::UNAUTHORIZED
    );
    let active = store
        .issue_key(&owner, merchant.id, "active writer", KeyScope::Write)
        .await
        .unwrap();
    store
        .review(
            &reviewer,
            merchant.id,
            ReviewDecision::Suspend,
            "Investigation",
        )
        .await
        .unwrap();
    for key in [&read.token, &active.token] {
        assert_eq!(
            store
                .invoice(InvoiceActor::ApiKey(key), invoice.id)
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            store
                .invoices(InvoiceActor::ApiKey(key), None)
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            store
                .create_invoice(InvoiceActor::ApiKey(key), ORIGIN, "key-created", input("3"))
                .await
                .err()
                .unwrap()
                .status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        store
            .create_invoice(
                InvoiceActor::User(&owner, merchant.id),
                ORIGIN,
                "key-created",
                input("3")
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    let suspended = store
        .invoice(InvoiceActor::User(&owner, merchant.id), invoice.id)
        .await
        .unwrap();
    assert_eq!(suspended.status, "pending");
    assert!(suspended.solana_pay_url.is_none());
    assert_eq!(
        store.public_checkout(token).await.err().unwrap().status,
        StatusCode::NOT_FOUND
    );
    let audit: String =
        sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(audit_events))::text FROM audit_events")
            .fetch_one(&admin)
            .await
            .unwrap();
    for secret in [
        token,
        expired_token.as_str(),
        read.token.as_str(),
        write.token.as_str(),
        active.token.as_str(),
    ] {
        assert!(!audit.contains(secret));
    }
    cleanup(&admin, runtime, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn database_enforces_rls_composite_wallet_fk_and_immutable_invoice_snapshots(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    let alice = identity("alice");
    let bob = identity("bob");
    let a = store.create_merchant(&alice, "Shop A").await.unwrap();
    let b = store.create_merchant(&bob, "Shop B").await.unwrap();
    verify(&store, &alice, a.id, 31).await;
    verify(&store, &bob, b.id, 32).await;
    let invoice = store
        .create_invoice(
            InvoiceActor::User(&alice, a.id),
            ORIGIN,
            "original",
            input("1"),
        )
        .await
        .unwrap()
        .invoice;
    store
        .create_invoice(
            InvoiceActor::User(&bob, b.id),
            ORIGIN,
            "original",
            input("1"),
        )
        .await
        .unwrap();
    for table in ["wallet_challenges", "receiving_wallets", "invoices"] {
        let hidden: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&runtime)
            .await
            .unwrap();
        assert_eq!(hidden, 0, "no tenant context: {table}");
    }
    let mut tx = runtime.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.merchant_id',$1,true), set_config('app.operator','false',true), set_config('app.user_id','',true)")
        .bind(a.id.to_string()).execute(&mut *tx).await.unwrap();
    for table in ["wallet_challenges", "receiving_wallets", "invoices"] {
        let visible: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(visible, 1, "own tenant: {table}");
        let foreign: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM {table} WHERE merchant_id=$1"
        ))
        .bind(b.id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(foreign, 0, "cross tenant: {table}");
    }
    let error = copy_invoice(&mut *tx, &invoice, b.id, "1000000", false)
        .await
        .err()
        .unwrap();
    assert_sqlstate(error, "42501");
    tx.rollback().await.unwrap();
    let error = sqlx::query("UPDATE invoices SET status='expired' WHERE id=$1")
        .bind(invoice.id)
        .execute(&runtime)
        .await
        .err()
        .unwrap();
    assert_sqlstate(error, "42501");
    let error = copy_invoice(&admin, &invoice, b.id, "1000000", false)
        .await
        .err()
        .unwrap();
    assert_sqlstate(error, "23503");
    for units in [
        "0",
        "-1",
        "1.0",
        "18446744073709551616",
        "9999999999999999999999999999999999999999",
    ] {
        assert_sqlstate(
            copy_invoice(&admin, &invoice, a.id, units, false)
                .await
                .err()
                .unwrap(),
            "23514",
        );
    }
    // A privileged writer still cannot retarget history, claim payment, or delete it.
    for mutation in [
        "UPDATE invoices SET recipient='11111111111111111111111111111111' WHERE id=$1",
        "UPDATE invoices SET amount_base_units='2' WHERE id=$1",
        "UPDATE invoices SET expires_at=expires_at+interval '1 hour' WHERE id=$1",
        "UPDATE invoices SET checkout_token=checkout_token || 'A' WHERE id=$1",
        "UPDATE invoices SET status='paid' WHERE id=$1",
        "DELETE FROM invoices WHERE id=$1",
    ] {
        let error = sqlx::query(mutation)
            .bind(invoice.id)
            .execute(&admin)
            .await
            .err()
            .unwrap();
        assert_sqlstate(error, "23514");
    }
    let unchanged = store
        .invoice(InvoiceActor::User(&alice, a.id), invoice.id)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&unchanged).unwrap(),
        serde_json::to_value(&invoice).unwrap()
    );
    sqlx::query("UPDATE invoices SET status='expired' WHERE id=$1")
        .bind(invoice.id)
        .execute(&admin)
        .await
        .unwrap();
    assert_sqlstate(
        sqlx::query("UPDATE invoices SET status='pending' WHERE id=$1")
            .bind(invoice.id)
            .execute(&admin)
            .await
            .err()
            .unwrap(),
        "23514",
    );
    let expired = store
        .invoice(InvoiceActor::User(&alice, a.id), invoice.id)
        .await
        .unwrap();
    assert_eq!(expired.status, "expired");
    assert!(expired.solana_pay_url.is_none());
    assert!(store
        .public_checkout(capability(&invoice))
        .await
        .unwrap()
        .solana_pay_url
        .is_none());
    cleanup(&admin, runtime, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn lock_waits_use_fresh_clocks_for_invoice_expiry_and_wallet_challenges(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    let owner = identity("lock-wait-owner");
    let merchant = store
        .create_merchant(&owner, "Lock wait shop")
        .await
        .unwrap();
    verify(&store, &owner, merchant.id, 41).await;
    approve(&store, &owner, merchant.id).await;
    let write = store
        .issue_key(&owner, merchant.id, "lock wait writer", KeyScope::Write)
        .await
        .unwrap();
    let source = store
        .create_invoice(
            InvoiceActor::ApiKey(&write.token),
            ORIGIN,
            "source",
            input("3"),
        )
        .await
        .unwrap()
        .invoice;
    // Warm two distinct connections before the short expiry window begins.
    let (first, second) = tokio::join!(runtime.acquire(), runtime.acquire());
    drop(first.unwrap());
    drop(second.unwrap());

    let invoice_id = Uuid::new_v4();
    let reference = address(&key(42));
    let token = format!("{}.{}", merchant.id, URL_SAFE_NO_PAD.encode([42u8; 32]));
    let expires_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "INSERT INTO invoices \
         (id,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,\
          amount_base_units,reference,description,external_id,status,policy,checkout_origin,\
          checkout_token,idempotency_key,request_hash,created_at,expires_at) \
         SELECT $2,merchant_id,wallet_id,merchant_name,recipient,network,mint,decimals,\
          amount_base_units,$3,description,external_id,'pending',policy,checkout_origin,\
          $4,'lock-wait-replay',request_hash,clock_timestamp()-interval '1 hour',\
          clock_timestamp()+interval '1 second' FROM invoices WHERE id=$1 \
         RETURNING expires_at",
    )
    .bind(source.id)
    .bind(invoice_id)
    .bind(&reference)
    .bind(&token)
    .fetch_one(&admin)
    .await
    .unwrap();
    let mut locked = admin.begin().await.unwrap();
    sqlx::query("SELECT id FROM merchants WHERE id=$1 FOR UPDATE")
        .bind(merchant.id)
        .execute(&mut *locked)
        .await
        .unwrap();

    // API-key actors share-lock the key compatibly, avoiding user-upsert serialization.
    let read_store = store.clone();
    let read_token = write.token.clone();
    let read = tokio::spawn(async move {
        read_store
            .invoice(InvoiceActor::ApiKey(&read_token), invoice_id)
            .await
    });
    let replay_store = store.clone();
    let replay_token = write.token.clone();
    let replay = tokio::spawn(async move {
        replay_store
            .create_invoice(
                InvoiceActor::ApiKey(&replay_token),
                ORIGIN,
                "lock-wait-replay",
                input("3"),
            )
            .await
    });
    wait_for_merchant_lock(&admin, 2, Some(expires_at)).await;
    tokio::time::timeout(std::time::Duration::from_secs(3),
        sqlx::query("SELECT pg_sleep((GREATEST(0,EXTRACT(EPOCH FROM ($1::timestamptz-clock_timestamp())))+0.05)::double precision)")
            .bind(expires_at).execute(&admin),
    ).await.expect("bounded wait for invoice expiry timed out").unwrap();
    let expired: bool = sqlx::query_scalar("SELECT clock_timestamp()>$1")
        .bind(expires_at)
        .fetch_one(&admin)
        .await
        .unwrap();
    assert!(expired);
    locked.commit().await.unwrap();
    let (read, replay) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(read, replay)
    })
    .await
    .expect("invoice requests did not finish after lock release");
    let read = read.unwrap().unwrap();
    let replay = replay.unwrap().unwrap();
    assert!(!replay.created);
    for invoice in [&read, &replay.invoice] {
        assert_eq!(invoice.id, invoice_id);
        assert_eq!(invoice.reference, reference);
        assert_eq!(capability(invoice), token);
        assert_eq!(invoice.status, "expired");
        assert!(invoice.solana_pay_url.is_none());
    }

    let mut locked = admin.begin().await.unwrap();
    sqlx::query("SELECT id FROM merchants WHERE id=$1 FOR UPDATE")
        .bind(merchant.id)
        .execute(&mut *locked)
        .await
        .unwrap();
    let challenge_store = store.clone();
    let challenge = tokio::spawn(async move {
        challenge_store
            .create_wallet_challenge(&owner, ORIGIN, merchant.id, &address(&key(43)))
            .await
    });
    wait_for_merchant_lock(&admin, 1, None).await;
    // More than one second distinguishes transaction-start issuance from fresh issuance,
    // while allowing a one-second margin in the remaining-lifetime assertion below.
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        sqlx::query("SELECT pg_sleep(1.2)").execute(&mut *locked),
    )
    .await
    .expect("bounded wallet lock wait timed out")
    .unwrap();
    let released_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *locked)
        .await
        .unwrap();
    locked.commit().await.unwrap();
    let challenge = tokio::time::timeout(std::time::Duration::from_secs(5), challenge)
        .await
        .expect("wallet challenge did not finish after lock release")
        .unwrap()
        .unwrap();
    assert!(
        challenge.expires_at > released_at + chrono::Duration::seconds(299),
        "a challenge issued after a lock wait must retain its fresh five-minute lifetime"
    );
    cleanup(&admin, runtime, &role).await;
}
