//! Run against a disposable PostgreSQL administrator connection:
//! DATABASE_URL=postgres://... cargo test -p solana-payments-hosted --test onboarding -- --ignored
//! Tests create isolated databases and temporarily create restricted runtime roles.
use axum::http::StatusCode;
use solana_payments_hosted::{
    auth::Identity,
    model::{ApprovalStatus, KeyScope, ReviewDecision},
    store::Store,
};
use sqlx::{postgres::PgPoolOptions, Executor, PgPool};
use uuid::Uuid;

fn identity(subject: &str, operator: bool) -> Identity {
    Identity {
        issuer: "https://issuer.example/".into(),
        subject: subject.into(),
        operator,
    }
}

async fn runtime_pool(admin: &PgPool) -> (PgPool, String) {
    let role = format!("onboarding_{}", Uuid::new_v4().simple());
    // The identifier is generated locally from a UUID, never supplied by a caller.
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

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn onboarding_is_tenant_isolated_and_independently_reviewed(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    assert!(Store::new(admin.clone())
        .check_runtime_role()
        .await
        .is_err());
    store.check_runtime_role().await.unwrap();
    store.ready().await.unwrap();

    let alice = identity("alice", false);
    let bob = identity("bob", false);
    let reviewer = identity("reviewer", true);
    let alice_operator = identity("alice", true);
    let a = store
        .create_merchant(&alice, " Alice's shop ")
        .await
        .unwrap();
    let b = store.create_merchant(&bob, "Bob's shop").await.unwrap();
    assert_eq!(a.status, ApprovalStatus::Draft);
    assert_eq!(a.name, "Alice's shop");
    assert_eq!(store.list_merchants(&alice, None).await.unwrap().len(), 1);
    assert_eq!(
        store.list_merchants(&bob, None).await.unwrap()[0]
            .merchant
            .id,
        b.id
    );
    assert_eq!(
        store.merchant(&bob, a.id).await.err().unwrap().status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        store
            .request_approval(&bob, a.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        store
            .issue_key(&bob, a.id, "stolen", KeyScope::Write)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        store.review_queue(&alice, None).await.err().unwrap().status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .review(&alice, a.id, ReviewDecision::Approve, "spoof")
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );

    let mut other_issuer = identity("alice", false);
    other_issuer.issuer = "https://different.example/".into();
    assert!(store
        .list_merchants(&other_issuer, None)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .merchant(&other_issuer, a.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );

    // A viewer can read a business, but cannot request approval or manage keys.
    admin.execute("INSERT INTO users (id,issuer,subject) VALUES ('00000000-0000-0000-0000-000000000099','https://issuer.example/','viewer')").await.unwrap();
    sqlx::query("INSERT INTO memberships (merchant_id,user_id,role) VALUES ($1,'00000000-0000-0000-0000-000000000099','viewer')")
        .bind(a.id).execute(&admin).await.unwrap();
    let viewer = identity("viewer", false);
    assert_eq!(store.merchant(&viewer, a.id).await.unwrap().id, a.id);
    assert_eq!(
        store
            .request_approval(&viewer, a.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .list_keys(&viewer, a.id, None)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );

    // Competing submissions serialize; exactly one transition succeeds.
    let (first, second) = tokio::join!(
        store.request_approval(&alice, a.id),
        store.request_approval(&alice, a.id)
    );
    assert_ne!(first.is_ok(), second.is_ok());
    assert_eq!(
        store.review_queue(&reviewer, None).await.unwrap()[0].id,
        a.id
    );
    assert_eq!(
        store
            .review(
                &alice_operator,
                a.id,
                ReviewDecision::Approve,
                "my own shop"
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .review(
                &identity("viewer", true),
                a.id,
                ReviewDecision::Approve,
                "member"
            )
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .review(&reviewer, a.id, ReviewDecision::Approve, " ")
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::BAD_REQUEST
    );
    let rejected = store
        .review(
            &reviewer,
            a.id,
            ReviewDecision::Reject,
            "More information needed",
        )
        .await
        .unwrap();
    assert_eq!(rejected.status, ApprovalStatus::Rejected);
    store.request_approval(&alice, a.id).await.unwrap();
    let approved = store
        .review(
            &reviewer,
            a.id,
            ReviewDecision::Approve,
            "Independent review complete",
        )
        .await
        .unwrap();
    assert_eq!(approved.status, ApprovalStatus::Approved);
    assert!(approved.reviewed_at.is_some());
    assert!(store
        .review_queue(&reviewer, None)
        .await
        .unwrap()
        .is_empty());

    let issued = store
        .issue_key(&alice, a.id, "Agent", KeyScope::Read)
        .await
        .unwrap();
    let serialized = serde_json::to_string(&issued).unwrap();
    assert!(serialized.contains(&issued.token));
    assert!(!serialized.contains("hash"));
    let metadata =
        serde_json::to_string(&store.list_keys(&alice, a.id, None).await.unwrap()).unwrap();
    assert!(!metadata.contains(&issued.token));
    assert!(!metadata.contains("hash"));
    let (bound, scope) = store.key_merchant(&issued.token).await.unwrap();
    assert_eq!(bound.id, a.id);
    assert_eq!(scope, KeyScope::Read);
    let tampered = issued.token.replace(&a.id.to_string(), &b.id.to_string());
    assert_eq!(
        store.key_merchant(&tampered).await.err().unwrap().status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        store
            .revoke_key(&bob, b.id, issued.key.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert!(store.key_merchant(&issued.token).await.is_ok());

    store
        .review(&reviewer, a.id, ReviewDecision::Suspend, "Investigation")
        .await
        .unwrap();
    assert_eq!(
        store
            .key_merchant(&issued.token)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .issue_key(&alice, a.id, "new", KeyScope::Read)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        store
            .request_approval(&alice, a.id)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );
    // Owners retain credential-revocation access while suspended.
    store.revoke_key(&alice, a.id, issued.key.id).await.unwrap();
    store.revoke_key(&alice, a.id, issued.key.id).await.unwrap();
    store
        .review(
            &reviewer,
            a.id,
            ReviewDecision::Approve,
            "Restored by independent review",
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .key_merchant(&issued.token)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::UNAUTHORIZED
    );

    for index in 0..20 {
        store
            .issue_key(&alice, a.id, &format!("key {index}"), KeyScope::Write)
            .await
            .unwrap();
    }
    assert_eq!(
        store
            .issue_key(&alice, a.id, "over limit", KeyScope::Read)
            .await
            .err()
            .unwrap()
            .status,
        StatusCode::CONFLICT
    );
    let audit: String = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(to_jsonb(audit_events))::text,'[]') FROM audit_events",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(audit.contains("merchant.reviewed"));
    assert!(audit.contains("api_key.revoked"));
    assert!(!audit.contains(&issued.token));
    assert!(!audit.contains("token_hash"));

    cleanup(&admin, runtime, &role).await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database/role creation privileges"]
async fn failed_audit_rolls_back_business_mutation(admin: PgPool) {
    let (runtime, role) = runtime_pool(&admin).await;
    let store = Store::new(runtime.clone());
    admin.execute("CREATE FUNCTION reject_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'test audit failure'; END; $$").await.unwrap();
    admin.execute("CREATE TRIGGER reject_audit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION reject_audit()").await.unwrap();
    assert!(store
        .create_merchant(&identity("rollback", false), "Must not persist")
        .await
        .is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM merchants")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let identities: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(identities, 0);
    cleanup(&admin, runtime, &role).await;
}
