//! HTTP contract tests use signed JWT fixtures and actual Ed25519 wallet proofs.
//! The separate payments integration tests exercise restricted PostgreSQL grants.
use super::*;
use axum::{body::Body, http::Request};
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    idempotency: Option<&str>,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        // Checkout origins must never come from attacker-controlled Host headers.
        .header(header::HOST, "attacker.example");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(key) = idempotency {
        request = request.header("Idempotency-Key", key);
    }
    let response = app
        .clone()
        .oneshot(
            request
                .body(
                    payload
                        .map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(Body::empty),
                )
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

async fn attach_wallet(app: &Router, owner: &str, merchant: &str, seed: u8) -> Value {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let address = bs58::encode(key.verifying_key().to_bytes()).into_string();
    let path = format!("/v1/merchants/{merchant}/wallet-challenges");
    let (status, body) = call(
        app,
        "POST",
        &path,
        Some(owner),
        None,
        Some(json!({"address":address})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let challenge = &body["challenge"];
    assert!(challenge["message"]
        .as_str()
        .unwrap()
        .contains("Origin: https://pay.example"));
    assert_eq!(challenge["network"], "devnet");
    let signature = bs58::encode(
        key.sign(challenge["message"].as_str().unwrap().as_bytes())
            .to_bytes(),
    )
    .into_string();
    let verify_path = format!("{path}/{}/verify", challenge["id"].as_str().unwrap());
    let proof = json!({"signature":signature});
    let (status, body) = call(
        app,
        "POST",
        &verify_path,
        Some(owner),
        None,
        Some(proof.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["wallet"]["address"], address);
    assert_eq!(body["wallet"]["is_default"], true);
    assert_eq!(
        call(app, "POST", &verify_path, Some(owner), None, Some(proof))
            .await
            .0,
        StatusCode::CONFLICT
    );
    body["wallet"].clone()
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with database creation privileges"]
async fn signed_wallet_to_invoice_checkout_preserves_terms_and_enforces_scopes(pool: sqlx::PgPool) {
    let app = router(AppState {
        store: Store::new(pool),
        auth: crate::auth::tests::authenticator(),
        frontend_origin: "https://pay.example".into(),
        network: SolanaNetwork::Devnet,
    });
    let owner = crate::auth::tests::sign(&crate::auth::tests::claims());
    let (status, body) = call(
        &app,
        "POST",
        "/v1/merchants",
        Some(&owner),
        None,
        Some(json!({"name":"HTTP devnet shop"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let merchant = body["merchant"]["id"].as_str().unwrap();
    let wallet = attach_wallet(&app, &owner, merchant, 71).await;
    let mut credentials = Vec::new();
    for scope in ["write", "read"] {
        let (status, body) = call(
            &app,
            "POST",
            &format!("/v1/merchants/{merchant}/api-keys"),
            Some(&owner),
            None,
            Some(json!({"name":scope,"scope":scope})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        credentials.push(body["api_key"]["token"].as_str().unwrap().to_owned());
    }
    let write_key = &credentials[0];
    let read_key = &credentials[1];
    let input =
        json!({"amount":"25.50","description":"Table 4","external_id":"internal-order-412"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/invoices",
            Some(write_key),
            None,
            Some(input.clone())
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/invoices",
            Some(read_key),
            Some("read-denied"),
            Some(input.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for field in ["network", "mint", "recipient", "status", "expires_at"] {
        let mut override_input = input.clone();
        override_input[field] = json!("mainnet");
        assert_eq!(
            call(
                &app,
                "POST",
                "/v1/invoices",
                Some(write_key),
                Some("override"),
                Some(override_input)
            )
            .await
            .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/invoices",
            Some(write_key),
            Some("numeric"),
            Some(json!({"amount":25.5}))
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let duplicate = Request::builder()
        .method("POST")
        .uri("/v1/invoices")
        .header(header::AUTHORIZATION, format!("Bearer {write_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", "one")
        .header("Idempotency-Key", "two")
        .body(Body::from(input.to_string()))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(duplicate).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let (status, created) = call(
        &app,
        "POST",
        "/v1/invoices",
        Some(write_key),
        Some("order-412"),
        Some(input.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["idempotent_replay"], false);
    assert_eq!(created["network"], "devnet");
    let invoice = &created["invoice"];
    assert_eq!(invoice["recipient"], wallet["address"]);
    assert_eq!(invoice["amount_base_units"], "25500000");
    assert_eq!(invoice["amount"], "25.5");
    assert_eq!(invoice["network"], "devnet");
    assert_eq!(invoice["test_mode"], true);
    assert_eq!(invoice["settlement_verification_enabled"], true);
    assert!(invoice["payment_receipt"].is_null());
    assert_eq!(invoice["payment_review_required"], false);
    assert_eq!(invoice["status"], "pending");
    let id = invoice["id"].as_str().unwrap();
    let url = invoice["checkout_url"].as_str().unwrap();
    let token = url.split("/#/checkout/").nth(1).unwrap();
    let (status, public) = call(
        &app,
        "GET",
        &format!("/v1/checkout/{token}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let checkout = &public["checkout"];
    assert_eq!(checkout["merchant_name"], "HTTP devnet shop");
    assert_eq!(checkout["solana_pay_url"], invoice["solana_pay_url"]);
    assert_eq!(checkout["description"], "Table 4");
    for private in [
        "id",
        "merchant_id",
        "wallet_id",
        "external_id",
        "policy",
        "checkout_token",
        "request_hash",
    ] {
        assert!(checkout.get(private).is_none(), "{private}");
    }
    assert!(!public.to_string().contains("internal-order-412"));
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/v1/invoices/{id}"),
            Some(read_key),
            None,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/v1/merchants/{merchant}/invoices/{id}"),
            Some(&owner),
            None,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/v1/merchants/{merchant}/wallets"),
            Some(write_key),
            None,
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let replacement = attach_wallet(&app, &owner, merchant, 72).await;
    let (status, replay) = call(
        &app,
        "POST",
        "/v1/invoices",
        Some(write_key),
        Some("order-412"),
        Some(input.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["invoice"]["id"], invoice["id"]);
    assert_eq!(replay["invoice"]["checkout_url"], invoice["checkout_url"]);
    assert_eq!(replay["invoice"]["recipient"], wallet["address"]);
    let (status, next) = call(
        &app,
        "POST",
        "/v1/invoices",
        Some(write_key),
        Some("new-order"),
        Some(input),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(next["invoice"]["recipient"], replacement["address"]);
    assert_ne!(next["invoice"]["reference"], invoice["reference"]);
    let (status, jwt_invoice) = call(
        &app,
        "POST",
        &format!("/v1/merchants/{merchant}/invoices"),
        Some(&owner),
        Some("dashboard-order"),
        Some(json!({"amount":"0.000001"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(jwt_invoice["invoice"]["amount_base_units"], "1");
}
