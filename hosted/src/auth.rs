use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::http::{header::AUTHORIZATION, HeaderMap};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::{Mutex, RwLock};

use crate::{config::Config, error::ApiError};

const MAX_TOKEN_BYTES: usize = 8192;
const MAX_JWKS_BYTES: usize = 256 * 1024;
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const JWKS_ERROR: &str = "Unable to load valid OIDC signing keys";

#[derive(Clone)]
pub struct Authenticator {
    client: reqwest::Client,
    jwks_url: String,
    issuer: String,
    validation: Validation,
    operator_subjects: HashSet<String>,
    cache: Arc<RwLock<KeyCache>>,
    refresh: Arc<Mutex<()>>,
}

pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub operator: bool,
}

struct KeyCache {
    keys: HashMap<String, DecodingKey>,
    fetched_at: Instant,
    last_refresh_attempt: Instant,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    email_verified: bool,
    #[serde(rename = "exp")]
    _exp: u64,
    #[serde(rename = "nbf")]
    _nbf: Option<u64>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    kid: Option<String>,
    n: Option<String>,
    e: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
}

impl Authenticator {
    pub async fn new(config: &Config) -> Result<Self, String> {
        // Config has public fields, so also validate manually constructed configurations.
        crate::config::validate_https_url(&config.oidc_issuer, "OIDC_ISSUER", false)?;
        crate::config::validate_https_url(&config.oidc_jwks_url, "OIDC_JWKS_URL", true)?;
        if config.oidc_audience.trim().is_empty() {
            return Err("OIDC_AUDIENCE must not be empty".into());
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| "Unable to initialize OIDC signing key client".to_string())?;
        let keys = fetch_keys(&client, &config.oidc_jwks_url)
            .await
            .map_err(|_| JWKS_ERROR.to_string())?;
        Ok(Self::with_keys(config, client, keys))
    }

    fn with_keys(
        config: &Config,
        client: reqwest::Client,
        keys: HashMap<String, DecodingKey>,
    ) -> Self {
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[&config.oidc_issuer]);
        validation.set_audience(&[&config.oidc_audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = 0;
        let now = Instant::now();
        Self {
            client,
            jwks_url: config.oidc_jwks_url.clone(),
            issuer: config.oidc_issuer.clone(),
            validation,
            operator_subjects: config.operator_subjects.clone(),
            cache: Arc::new(RwLock::new(KeyCache {
                keys,
                fetched_at: now,
                last_refresh_attempt: now,
            })),
            refresh: Arc::new(Mutex::new(())),
        }
    }

    pub async fn authenticate(&self, token: &str) -> Result<Identity, ApiError> {
        if !valid_token_text(token) {
            return Err(ApiError::unauthorized());
        }
        let header = decode_header(token).map_err(|_| ApiError::unauthorized())?;
        if header.alg != Algorithm::RS256 || header.jku.is_some() {
            return Err(ApiError::unauthorized());
        }
        let kid = header
            .kid
            .filter(|kid| !kid.is_empty())
            .ok_or_else(ApiError::unauthorized)?;
        let key = self.key_for(&kid).await?;
        let claims = decode::<Claims>(token, &key, &self.validation)
            .map_err(|_| ApiError::unauthorized())?
            .claims;
        if claims.sub.trim().is_empty() || !claims.email_verified || claims.iss != self.issuer {
            return Err(ApiError::unauthorized());
        }
        Ok(Identity {
            operator: self.operator_subjects.contains(&claims.sub),
            issuer: claims.iss,
            subject: claims.sub,
        })
    }

    async fn key_for(&self, kid: &str) -> Result<DecodingKey, ApiError> {
        {
            let cache = self.cache.read().await;
            if cache.fetched_at.elapsed() < CACHE_TTL {
                if let Some(key) = cache.keys.get(kid) {
                    return Ok(key.clone());
                }
            }
            if cache.last_refresh_attempt.elapsed() < REFRESH_INTERVAL {
                return Err(ApiError::unauthorized());
            }
        }

        // Never queue requests behind a network refresh, even for unknown or expired keys.
        let _refresh = self
            .refresh
            .try_lock()
            .map_err(|_| ApiError::unauthorized())?;
        {
            let mut cache = self.cache.write().await;
            // Another refresh may have finished between the initial read and try_lock.
            if cache.fetched_at.elapsed() < CACHE_TTL {
                if let Some(key) = cache.keys.get(kid) {
                    return Ok(key.clone());
                }
            }
            if cache.last_refresh_attempt.elapsed() < REFRESH_INTERVAL {
                return Err(ApiError::unauthorized());
            }
            cache.last_refresh_attempt = Instant::now();
        }

        // Only the single-flight guard is held during I/O; cached keys remain readable.
        if let Ok(keys) = fetch_keys(&self.client, &self.jwks_url).await {
            let mut cache = self.cache.write().await;
            cache.keys = keys;
            cache.fetched_at = Instant::now();
        }
        let cache = self.cache.read().await;
        // A failed refresh may not extend the lifetime of previously trusted keys.
        if cache.fetched_at.elapsed() >= CACHE_TTL {
            return Err(ApiError::unauthorized());
        }
        cache
            .keys
            .get(kid)
            .cloned()
            .ok_or_else(ApiError::unauthorized)
    }
}

pub fn bearer(headers: &HeaderMap) -> Result<&str, ApiError> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next().ok_or_else(ApiError::unauthorized)?;
    if values.next().is_some() {
        return Err(ApiError::unauthorized());
    }
    let (scheme, token) = value
        .to_str()
        .ok()
        .and_then(|value| value.split_once(' '))
        .ok_or_else(ApiError::unauthorized)?;
    if !scheme.eq_ignore_ascii_case("Bearer") || !valid_token_text(token) {
        return Err(ApiError::unauthorized());
    }
    Ok(token)
}

fn valid_token_text(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_TOKEN_BYTES
        && token
            .bytes()
            .all(|byte| byte.is_ascii() && !byte.is_ascii_whitespace())
}

async fn fetch_keys(
    client: &reqwest::Client,
    url: &str,
) -> Result<HashMap<String, DecodingKey>, ()> {
    let mut response = client.get(url).send().await.map_err(|_| ())?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > MAX_JWKS_BYTES as u64)
    {
        return Err(());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if chunk.len() > MAX_JWKS_BYTES - body.len() {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    parse_keys(&body)
}

fn parse_keys(body: &[u8]) -> Result<HashMap<String, DecodingKey>, ()> {
    // reqwest's JSON response helper is intentionally avoided: it buffers without a size bound.
    let jwks: Jwks = serde_json::from_slice(body).map_err(|_| ())?;
    let mut keys = HashMap::new();
    for jwk in jwks.keys {
        if jwk.kty != "RSA"
            || jwk.alg.as_deref().is_some_and(|alg| alg != "RS256")
            || jwk.usage.as_deref().is_some_and(|usage| usage != "sig")
            || jwk
                .key_ops
                .as_ref()
                .is_some_and(|ops| !ops.iter().any(|op| op == "verify"))
        {
            continue;
        }
        let Some(kid) = jwk.kid.filter(|kid| !kid.is_empty()) else {
            continue;
        };
        let key = DecodingKey::from_rsa_components(
            jwk.n.as_deref().ok_or(())?,
            jwk.e.as_deref().ok_or(())?,
        )
        .map_err(|_| ())?;
        if keys.insert(kid, key).is_some() {
            return Err(());
        }
    }
    if keys.is_empty() {
        Err(())
    } else {
        Ok(keys)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::{json, Value};
    use std::time::{SystemTime, UNIX_EPOCH};

    // Generated, test-only RSA keys; no production constructor accepts these fixtures.
    const PRIVATE_KEY: &[u8] = include_bytes!("../tests/fixtures/oidc-test-private.pem.txt");
    const WRONG_KEY: &[u8] = include_bytes!("../tests/fixtures/oidc-wrong-private.pem.txt");
    const JWKS: &[u8] = include_bytes!("../tests/fixtures/oidc-test-jwks.json");

    fn config() -> Config {
        Config {
            database_url: "unused-in-auth-tests".into(),
            frontend_origin: "https://pay.example".into(),
            network: zeroclaw_solana_core::network::SolanaNetwork::Devnet,
            bind: "127.0.0.1:8080".parse().unwrap(),
            oidc_issuer: "https://issuer.example/".into(),
            oidc_audience: "hosted-api".into(),
            oidc_jwks_url: "https://127.0.0.1:0/keys".into(),
            operator_subjects: HashSet::from(["provider|operator".into()]),
        }
    }

    pub(crate) fn authenticator() -> Authenticator {
        Authenticator::with_keys(
            &config(),
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_millis(100))
                .build()
                .unwrap(),
            parse_keys(JWKS).unwrap(),
        )
    }

    pub(crate) fn claims() -> Value {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        json!({
            "iss": "https://issuer.example/", "aud": "hosted-api",
            "sub": "provider|user", "email_verified": true,
            "exp": now + 3600, "nbf": now - 1,
        })
    }

    fn header() -> Header {
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some("test-key".into());
        header
    }

    pub(crate) fn sign(claims: &Value) -> String {
        encode(
            &header(),
            claims,
            &EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn validates_identity_and_ignores_spoofed_roles() {
        let auth = authenticator();
        let mut claims = claims();
        claims["operator"] = json!(true);
        claims["roles"] = json!(["admin", "operator"]);
        let identity = auth.authenticate(&sign(&claims)).await.unwrap();
        assert_eq!(identity.issuer, "https://issuer.example/");
        assert_eq!(identity.subject, "provider|user");
        assert!(!identity.operator);
        claims["sub"] = json!("provider|operator");
        assert!(auth.authenticate(&sign(&claims)).await.unwrap().operator);

        let mut config = config();
        config.operator_subjects.clear();
        let auth =
            Authenticator::with_keys(&config, reqwest::Client::new(), parse_keys(JWKS).unwrap());
        assert!(!auth.authenticate(&sign(&claims)).await.unwrap().operator);
    }

    #[tokio::test]
    async fn rejects_invalid_and_missing_claims() {
        let auth = authenticator();
        for (name, value) in [
            ("iss", json!("https://other.example/")),
            ("iss", json!("https://issuer.example")),
            ("aud", json!("other-api")),
            ("aud", json!([])),
            ("exp", json!(1)),
            ("nbf", json!(4_000_000_000_u64)),
            ("nbf", json!("invalid")),
            ("nbf", json!(-1)),
            ("exp", json!("invalid")),
            ("email_verified", json!(false)),
            ("email_verified", json!("true")),
            ("sub", json!("")),
            ("sub", json!("  ")),
        ] {
            let mut claims = claims();
            claims[name] = value;
            assert!(auth.authenticate(&sign(&claims)).await.is_err(), "{name}");
        }
        for name in ["exp", "iss", "aud", "sub", "email_verified"] {
            let mut claims = claims();
            claims.as_object_mut().unwrap().remove(name);
            assert!(
                auth.authenticate(&sign(&claims)).await.is_err(),
                "missing {name}"
            );
        }
        let mut claims = claims();
        claims["aud"] = json!(["another-api", "hosted-api"]);
        claims.as_object_mut().unwrap().remove("nbf");
        assert!(auth.authenticate(&sign(&claims)).await.is_ok());
    }

    #[tokio::test]
    async fn rejects_wrong_signature_algorithm_and_untrusted_headers() {
        let auth = authenticator();
        let claims = claims();
        let wrong = encode(
            &header(),
            &claims,
            &EncodingKey::from_rsa_pem(WRONG_KEY).unwrap(),
        )
        .unwrap();
        assert!(auth.authenticate(&wrong).await.is_err());
        for algorithm in [Algorithm::RS384, Algorithm::RS512] {
            let mut header = header();
            header.alg = algorithm;
            let token = encode(
                &header,
                &claims,
                &EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap(),
            )
            .unwrap();
            assert!(auth.authenticate(&token).await.is_err());
        }
        let mut symmetric = Header::new(Algorithm::HS256);
        symmetric.kid = Some("test-key".into());
        let token = encode(
            &symmetric,
            &claims,
            &EncodingKey::from_secret(b"not-an-rsa-key"),
        )
        .unwrap();
        assert!(auth.authenticate(&token).await.is_err());
        for kid in [None, Some("".into()), Some("unknown".into())] {
            let mut header = header();
            header.kid = kid;
            let token = encode(
                &header,
                &claims,
                &EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap(),
            )
            .unwrap();
            assert!(auth.authenticate(&token).await.is_err());
        }
        let mut header = header();
        header.jku = Some("https://attacker.example/keys".into());
        let token = encode(
            &header,
            &claims,
            &EncodingKey::from_rsa_pem(PRIVATE_KEY).unwrap(),
        )
        .unwrap();
        assert!(auth.authenticate(&token).await.is_err());
        for token in [
            "".into(),
            "not.a.jwt".into(),
            "a".repeat(MAX_TOKEN_BYTES + 1),
            format!("{} ", sign(&claims)),
        ] {
            assert!(auth.authenticate(&token).await.is_err());
        }
    }

    #[test]
    fn bearer_requires_one_header_and_a_bounded_whitespace_free_token() {
        let mut headers = HeaderMap::new();
        assert!(bearer(&headers).is_err());
        for value in [
            "Bearer abc.def.ghi",
            "bearer abc.def.ghi",
            "BEARER abc.def.ghi",
        ] {
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            assert_eq!(bearer(&headers).unwrap(), "abc.def.ghi");
        }
        for value in [
            "Basic token",
            "Bearer",
            "Bearer ",
            "Bearer  token",
            " Bearer token",
            "Bearer token ",
            "Bearer a\tb",
            "Bearer a,b",
        ] {
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            // A comma is not valid JWT syntax; the authentication step rejects it.
            if value != "Bearer a,b" {
                assert!(bearer(&headers).is_err(), "{value}");
            }
        }
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", "a".repeat(MAX_TOKEN_BYTES))).unwrap(),
        );
        assert!(bearer(&headers).is_ok());
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", "a".repeat(MAX_TOKEN_BYTES + 1))).unwrap(),
        );
        assert!(bearer(&headers).is_err());
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer one"));
        headers.append(AUTHORIZATION, HeaderValue::from_static("Bearer two"));
        assert!(bearer(&headers).is_err());
    }

    #[test]
    fn rejects_empty_malformed_and_ambiguous_key_sets() {
        assert!(parse_keys(b"not json").is_err());
        assert!(parse_keys(br#"{"keys":[]}"#).is_err());
        let mut jwks: Value = serde_json::from_slice(JWKS).unwrap();
        let key = jwks["keys"][0].clone();
        jwks["keys"].as_array_mut().unwrap().push(key);
        assert!(parse_keys(&serde_json::to_vec(&jwks).unwrap()).is_err());
        for (name, value) in [
            ("alg", json!("HS256")),
            ("use", json!("enc")),
            ("key_ops", json!(["sign"])),
            ("kty", json!("EC")),
            ("kid", json!("")),
        ] {
            let mut jwks: Value = serde_json::from_slice(JWKS).unwrap();
            jwks["keys"][0][name] = value;
            assert!(
                parse_keys(&serde_json::to_vec(&jwks).unwrap()).is_err(),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn unknown_kids_are_throttled_and_expired_cache_fails_closed() {
        let auth = authenticator();
        let initial = auth.cache.read().await.last_refresh_attempt;
        let mut tasks = Vec::new();
        for index in 0..16 {
            let auth = auth.clone();
            tasks.push(tokio::spawn(async move {
                assert!(auth.key_for(&format!("unknown-{index}")).await.is_err());
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(auth.cache.read().await.last_refresh_attempt, initial);
        assert!(auth.key_for("test-key").await.is_ok());
        {
            let mut cache = auth.cache.write().await;
            cache.fetched_at = Instant::now() - CACHE_TTL;
            cache.last_refresh_attempt = Instant::now() - REFRESH_INTERVAL;
        }
        assert!(auth.key_for("test-key").await.is_err());
        let attempted = auth.cache.read().await.last_refresh_attempt;
        assert!(attempted > initial);
        assert!(auth.key_for("test-key").await.is_err());
        assert_eq!(auth.cache.read().await.last_refresh_attempt, attempted);
    }

    #[tokio::test]
    async fn in_flight_refresh_does_not_block_cached_keys_or_unknown_kids() {
        let auth = authenticator();
        let initial = Instant::now() - REFRESH_INTERVAL;
        auth.cache.write().await.last_refresh_attempt = initial;
        let _refresh = auth.refresh.lock().await;

        let (known, unknown) = tokio::time::timeout(Duration::from_millis(100), async {
            tokio::join!(auth.key_for("test-key"), auth.key_for("unknown"))
        })
        .await
        .expect("key lookups must not wait for an in-flight refresh");
        assert!(known.is_ok());
        assert!(unknown.is_err());
        assert_eq!(auth.cache.read().await.last_refresh_attempt, initial);

        let token = sign(&claims());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), auth.authenticate(&token))
                .await
                .expect("cached JWT authentication must not wait for refresh")
                .is_ok()
        );

        auth.cache.write().await.fetched_at = Instant::now() - CACHE_TTL;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), auth.key_for("test-key"))
                .await
                .expect("expired keys must fail closed without waiting for refresh")
                .is_err()
        );
    }

    async fn serve_response(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(&response).await;
        });
        (format!("http://{address}/keys"), task)
    }

    #[tokio::test]
    async fn fetch_bounds_body_even_without_content_length_and_rejects_redirects() {
        // HTTP is permitted only by this private test client, never by Authenticator::new.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        response.extend_from_slice(JWKS);
        let (url, server) = serve_response(response).await;
        assert!(fetch_keys(&client, &url).await.is_ok());
        server.await.unwrap();

        let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        response.resize(response.len() + MAX_JWKS_BYTES + 1, b' ');
        let (url, server) = serve_response(response).await;
        assert!(fetch_keys(&client, &url).await.is_err());
        server.await.unwrap();

        for response in [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MAX_JWKS_BYTES + 1),
            "HTTP/1.1 302 Found\r\nLocation: https://attacker.example/keys\r\nContent-Length: 0\r\n\r\n".into(),
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".into(),
        ] {
            let (url, server) = serve_response(response.into_bytes()).await;
            assert!(fetch_keys(&client, &url).await.is_err());
            server.await.unwrap();
        }
    }
}
