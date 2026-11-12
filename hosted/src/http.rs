use axum::{
    error_handling::HandleErrorLayer,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tower::{BoxError, ServiceBuilder};
use uuid::Uuid;

use crate::{
    auth::{bearer, Authenticator, Identity},
    error::ApiError,
    invoice::{InvoiceActor, InvoiceCreation, InvoiceInput},
    model::{KeyScope, ReviewDecision},
    store::Store,
};

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub auth: Authenticator,
    pub payment_origin: String,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route(
            "/health/live",
            get(|| async { Json(json!({"status":"ok"})) }),
        )
        .route("/health/ready", get(ready))
        .route("/v1/merchants", post(create_merchant).get(list_merchants))
        .route("/v1/merchants/{merchant}", get(merchant))
        .route("/v1/merchants/{merchant}/approval", post(request_approval))
        .route(
            "/v1/merchants/{merchant}/api-keys",
            post(issue_key).get(list_keys),
        )
        .route(
            "/v1/merchants/{merchant}/api-keys/{key}",
            delete(revoke_key),
        )
        .route(
            "/v1/merchants/{merchant}/wallet-challenges",
            post(wallet_challenge),
        )
        .route(
            "/v1/merchants/{merchant}/wallet-challenges/{challenge}/verify",
            post(verify_wallet),
        )
        .route("/v1/merchants/{merchant}/wallets", get(wallets))
        .route(
            "/v1/merchants/{merchant}/invoices",
            post(create_invoice).get(invoices),
        )
        .route("/v1/merchants/{merchant}/invoices/{invoice}", get(invoice))
        .route("/v1/invoices", post(key_create_invoice).get(key_invoices))
        .route("/v1/invoices/{invoice}", get(key_invoice))
        .route("/v1/checkout/{token}", get(checkout))
        .route("/v1/merchant", get(key_merchant))
        .route("/v1/operator/merchants", get(review_queue))
        .route("/v1/operator/merchants/{merchant}/review", post(review))
        .fallback(|| async { ApiError::not_found() })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(
            ServiceBuilder::new()
                .layer(HandleErrorLayer::new(|_: BoxError| async {
                    StatusCode::SERVICE_UNAVAILABLE
                }))
                .load_shed()
                .concurrency_limit(128),
        )
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn security_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    // Credential issuance and merchant information must not be cached by proxies.
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn identity(state: &AppState, headers: &HeaderMap) -> Result<Identity, ApiError> {
    state.auth.authenticate(bearer(headers)?).await
}

async fn ready(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    state.store.ready().await?;
    Ok(Json(
        json!({"status":"ok","milestone":"devnet_invoices","mainnet_payments_enabled":false}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateMerchant {
    name: String,
}

async fn create_merchant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateMerchant>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = identity(&state, &headers).await?;
    let merchant = state.store.create_merchant(&caller, &input.name).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"merchant":merchant,"mainnet_payments_enabled":false})),
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

async fn list_merchants(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let data = state.store.list_merchants(&caller, page.after).await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().merchant.id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

async fn merchant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let merchant = state.store.merchant(&caller, id).await?;
    Ok(Json(
        json!({"merchant":merchant,"mainnet_payments_enabled":false}),
    ))
}

async fn request_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let merchant = state.store.request_approval(&caller, id).await?;
    Ok(Json(
        json!({"merchant":merchant,"mainnet_payments_enabled":false}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateKey {
    name: String,
    scope: KeyScope,
}

async fn issue_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<CreateKey>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = identity(&state, &headers).await?;
    let key = state
        .store
        .issue_key(&caller, id, &input.name, input.scope)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"api_key":key}))))
}

async fn list_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let data = state.store.list_keys(&caller, id, page.after).await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

async fn revoke_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, key)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let caller = identity(&state, &headers).await?;
    state.store.revoke_key(&caller, id, key).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn key_merchant(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (merchant, scope) = state.store.key_merchant(bearer(&headers)?).await?;
    Ok(Json(
        json!({"merchant":merchant,"scope":scope,"mainnet_payments_enabled":false}),
    ))
}

async fn review_queue(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let data = state.store.review_queue(&caller, page.after).await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    decision: ReviewDecision,
    note: String,
}

async fn review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Review>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let merchant = state
        .store
        .review(&caller, id, input.decision, &input.note)
        .await?;
    Ok(Json(
        json!({"merchant":merchant,"mainnet_payments_enabled":false}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WalletAddress {
    address: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WalletSignature {
    signature: String,
}

async fn wallet_challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(merchant): Path<Uuid>,
    Json(input): Json<WalletAddress>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = identity(&state, &headers).await?;
    let challenge = state
        .store
        .create_wallet_challenge(&caller, &state.payment_origin, merchant, &input.address)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"challenge":challenge,"mainnet_payments_enabled":false})),
    ))
}

async fn verify_wallet(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((merchant, challenge)): Path<(Uuid, Uuid)>,
    Json(input): Json<WalletSignature>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let wallet = state
        .store
        .verify_wallet(
            &caller,
            &state.payment_origin,
            merchant,
            challenge,
            &input.signature,
        )
        .await?;
    Ok(Json(
        json!({"wallet":wallet,"mainnet_payments_enabled":false}),
    ))
}

async fn wallets(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(merchant): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let data = state.store.wallets(&caller, merchant, page.after).await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

fn idempotency_key(headers: &HeaderMap) -> Result<&str, ApiError> {
    let mut values = headers.get_all("idempotency-key").iter();
    let value = values
        .next()
        .ok_or_else(|| ApiError::invalid("Exactly one Idempotency-Key header is required"))?;
    if values.next().is_some() {
        return Err(ApiError::invalid(
            "Exactly one Idempotency-Key header is required",
        ));
    }
    value
        .to_str()
        .map_err(|_| ApiError::invalid("Invalid Idempotency-Key header"))
}

fn invoice_response(result: InvoiceCreation) -> (StatusCode, Json<Value>) {
    let status = if result.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    (
        status,
        Json(
            json!({"invoice":result.invoice,"idempotent_replay":!result.created,"mainnet_payments_enabled":false}),
        ),
    )
}

async fn create_invoice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(merchant): Path<Uuid>,
    Json(input): Json<InvoiceInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = identity(&state, &headers).await?;
    let result = state
        .store
        .create_invoice(
            InvoiceActor::User(&caller, merchant),
            &state.payment_origin,
            idempotency_key(&headers)?,
            input,
        )
        .await?;
    Ok(invoice_response(result))
}

async fn invoices(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(merchant): Path<Uuid>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let data = state
        .store
        .invoices(InvoiceActor::User(&caller, merchant), page.after)
        .await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

async fn invoice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((merchant, invoice)): Path<(Uuid, Uuid)>,
) -> Result<Json<Value>, ApiError> {
    let caller = identity(&state, &headers).await?;
    let invoice = state
        .store
        .invoice(InvoiceActor::User(&caller, merchant), invoice)
        .await?;
    Ok(Json(
        json!({"invoice":invoice,"mainnet_payments_enabled":false}),
    ))
}

async fn key_create_invoice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<InvoiceInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let result = state
        .store
        .create_invoice(
            InvoiceActor::ApiKey(bearer(&headers)?),
            &state.payment_origin,
            idempotency_key(&headers)?,
            input,
        )
        .await?;
    Ok(invoice_response(result))
}

async fn key_invoices(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let data = state
        .store
        .invoices(InvoiceActor::ApiKey(bearer(&headers)?), page.after)
        .await?;
    let next = (data.len() == 100).then(|| data.last().unwrap().id);
    Ok(Json(json!({"data":data,"next_cursor":next})))
}

async fn key_invoice(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let invoice = state
        .store
        .invoice(InvoiceActor::ApiKey(bearer(&headers)?), id)
        .await?;
    Ok(Json(
        json!({"invoice":invoice,"mainnet_payments_enabled":false}),
    ))
}

async fn checkout(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let checkout = state.store.public_checkout(&token).await?;
    Ok(Json(
        json!({"checkout":checkout,"mainnet_payments_enabled":false}),
    ))
}

#[cfg(test)]
mod payment_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use sqlx::postgres::PgPoolOptions;
    use tower::ServiceExt;

    fn app() -> Router {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap();
        router(AppState {
            store: Store::new(pool),
            auth: crate::auth::tests::authenticator(),
            payment_origin: "https://pay.example".into(),
        })
    }

    #[tokio::test]
    async fn liveness_is_public_and_sensitive_responses_are_not_cacheable() {
        let response = app()
            .oneshot(
                Request::builder()
                    .uri("/health/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"status":"ok"})
        );
    }

    #[tokio::test]
    async fn management_routes_reject_missing_or_api_key_credentials_before_database_access() {
        for path in ["/v1/merchants", "/v1/operator/merchants"] {
            for token in [
                None,
                Some("Bearer spk_not_a_jwt"),
                Some("Bearer bad.jwt.signature"),
            ] {
                let mut request = Request::builder().uri(path);
                if let Some(token) = token {
                    request = request.header(header::AUTHORIZATION, token);
                }
                let response = app()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            }
        }
    }

    #[tokio::test]
    async fn clients_cannot_assign_approval_or_owner_fields() {
        let token = crate::auth::tests::sign(&crate::auth::tests::claims());
        for field in ["status", "merchant_id", "owner_id", "operator"] {
            let mut payload = json!({"name":"Shop"});
            payload[field] = json!("approved");
            let response = app()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/merchants")
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
    }

    #[tokio::test]
    async fn oversized_requests_are_rejected_and_mainnet_routes_are_not_exposed() {
        let response = app()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/merchants")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"name":"a".repeat(17000)}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let response = app()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/mainnet/invoices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    async fn call(
        app: &Router,
        method: &str,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(
                body.map(|v| Body::from(v.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, body)
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires disposable PostgreSQL with database creation privileges"]
    async fn http_onboarding_validates_signed_identities_and_keeps_payments_disabled(
        pool: sqlx::PgPool,
    ) {
        let app = router(AppState {
            store: Store::new(pool),
            auth: crate::auth::tests::authenticator(),
            payment_origin: "https://pay.example".into(),
        });
        let claims = crate::auth::tests::claims();
        let owner = crate::auth::tests::sign(&claims);
        let mut operator_claims = claims.clone();
        operator_claims["sub"] = json!("provider|operator");
        let operator = crate::auth::tests::sign(&operator_claims);
        let mut outsider_claims = claims.clone();
        outsider_claims["sub"] = json!("outsider");
        outsider_claims["operator"] = json!(true);
        let outsider = crate::auth::tests::sign(&outsider_claims);

        let (status, created) = call(
            &app,
            "POST",
            "/v1/merchants",
            &owner,
            Some(json!({"name":"HTTP Shop"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["merchant"]["status"], "draft");
        assert_eq!(created["mainnet_payments_enabled"], false);
        let id = created["merchant"]["id"].as_str().unwrap();
        let path = format!("/v1/merchants/{id}");
        assert_eq!(
            call(&app, "GET", &path, &outsider, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&app, "GET", "/v1/operator/merchants", &outsider, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, submitted) =
            call(&app, "POST", &format!("{path}/approval"), &owner, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(submitted["merchant"]["status"], "pending");
        let (status, queue) = call(&app, "GET", "/v1/operator/merchants", &operator, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(queue["data"][0]["id"], id);
        let (status, reviewed) = call(
            &app,
            "POST",
            &format!("/v1/operator/merchants/{id}/review"),
            &operator,
            Some(json!({"decision":"approve","note":"Independent HTTP review"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reviewed["merchant"]["status"], "approved");
        assert_eq!(reviewed["mainnet_payments_enabled"], false);
        let (status, issued) = call(
            &app,
            "POST",
            &format!("{path}/api-keys"),
            &owner,
            Some(json!({"name":"HTTP agent","scope":"read"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let key = issued["api_key"]["token"].as_str().unwrap();
        let key_id = issued["api_key"]["id"].as_str().unwrap();
        let (status, bound) = call(&app, "GET", "/v1/merchant", key, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bound["merchant"]["id"], id);
        assert_eq!(bound["mainnet_payments_enabled"], false);
        assert_eq!(
            call(&app, "GET", "/v1/merchants", key, None).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                &app,
                "DELETE",
                &format!("{path}/api-keys/{key_id}"),
                &owner,
                None
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(&app, "GET", "/v1/merchant", key, None).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
}
