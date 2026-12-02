//! Bounded, credential-safe devnet RPC transport. The caller must check the genesis
//! hash before trusting an endpoint; finalized commitment alone is not a network check.
use std::future::Future;

use reqwest::{redirect::Policy, Client, Url};
use serde_json::{json, Value};

pub const DEVNET_GENESIS_HASH: &str = zeroclaw_solana_core::network::DEVNET_GENESIS_HASH;
pub const PAGE_SIZE: usize = 50;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct SignatureInfo {
    pub signature: String,
    pub slot: u64,
    pub err: Option<Value>,
    pub block_time: Option<i64>,
}

/// Deliberately contains no provider URL, response body, or underlying error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcError {
    Transport,
    InvalidResponse,
    WrongNetwork,
}

pub trait SolanaRpc: Send + Sync {
    fn genesis_hash(&self) -> impl Future<Output = Result<String, RpcError>> + Send;
    fn signatures(
        &self,
        reference: &str,
        before: Option<&str>,
        until: Option<&str>,
    ) -> impl Future<Output = Result<Vec<SignatureInfo>, RpcError>> + Send;
    fn transaction(
        &self,
        signature: &str,
    ) -> impl Future<Output = Result<Option<Value>, RpcError>> + Send;
}

// Do not derive Debug: the URL can contain provider credentials in its query/path.
#[derive(Clone)]
pub struct HttpRpc {
    client: Client,
    url: Url,
}

impl HttpRpc {
    pub fn new(url: &str) -> Result<Self, RpcError> {
        let parsed = Url::parse(url).map_err(|_| RpcError::InvalidResponse)?;
        let authority = url
            .split_once("://")
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
            .ok_or(RpcError::InvalidResponse)?;
        let host = parsed.host_str().unwrap_or_default();
        let loopback = host == "localhost"
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !parsed.has_host()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || authority.contains('@')
            || parsed.fragment().is_some()
            || !(parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback))
        {
            return Err(RpcError::InvalidResponse);
        }
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(Policy::none())
            .build()
            .map_err(|_| RpcError::Transport)?;
        Ok(Self {
            client,
            url: parsed,
        })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        // An ID is scoped to its individual HTTP exchange, not to the client.
        let mut response = self
            .client
            .post(self.url.clone())
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
            .send()
            .await
            .map_err(|_| RpcError::Transport)?;
        if !response.status().is_success() {
            return Err(RpcError::Transport);
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY_BYTES as u64)
        {
            return Err(RpcError::InvalidResponse);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| RpcError::Transport)? {
            if chunk.len() > MAX_BODY_BYTES - body.len() {
                return Err(RpcError::InvalidResponse);
            }
            body.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&body).map_err(|_| RpcError::InvalidResponse)?;
        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || value.get("id").and_then(Value::as_u64) != Some(1)
            || value.get("error").is_some()
        {
            return Err(RpcError::InvalidResponse);
        }
        value
            .get("result")
            .cloned()
            .ok_or(RpcError::InvalidResponse)
    }
}

fn canonical_base58(value: &str, bytes: usize) -> bool {
    if value.len() > bytes * 2 {
        return false;
    }
    let Ok(decoded) = bs58::decode(value).into_vec() else {
        return false;
    };
    decoded.len() == bytes && bs58::encode(decoded).into_string() == value
}

impl SolanaRpc for HttpRpc {
    async fn genesis_hash(&self) -> Result<String, RpcError> {
        let result = self.request("getGenesisHash", json!([])).await?;
        let hash = result.as_str().ok_or(RpcError::InvalidResponse)?;
        // Cluster genesis identifiers are not necessarily 32 decoded bytes (the
        // devnet identifier above is shorter). The caller compares the exact string.
        if hash.is_empty() || hash.len() > 64 || bs58::decode(hash).into_vec().is_err() {
            return Err(RpcError::InvalidResponse);
        }
        Ok(hash.to_owned())
    }

    async fn signatures(
        &self,
        reference: &str,
        before: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<SignatureInfo>, RpcError> {
        if !canonical_base58(reference, 32)
            || before.is_some_and(|s| !canonical_base58(s, 64))
            || until.is_some_and(|s| !canonical_base58(s, 64))
        {
            return Err(RpcError::InvalidResponse);
        }
        let mut config = json!({"commitment": "finalized", "limit": PAGE_SIZE});
        if let Some(before) = before {
            config["before"] = json!(before);
        }
        if let Some(until) = until {
            config["until"] = json!(until);
        }
        let result = self
            .request("getSignaturesForAddress", json!([reference, config]))
            .await?;
        let entries = result.as_array().ok_or(RpcError::InvalidResponse)?;
        if entries.len() > PAGE_SIZE {
            return Err(RpcError::InvalidResponse);
        }
        entries
            .iter()
            .map(|entry| {
                if entry.get("confirmationStatus").and_then(Value::as_str) != Some("finalized") {
                    return Err(RpcError::InvalidResponse);
                }
                let signature = entry
                    .get("signature")
                    .and_then(Value::as_str)
                    .filter(|s| canonical_base58(s, 64))
                    .ok_or(RpcError::InvalidResponse)?;
                let slot = entry
                    .get("slot")
                    .and_then(Value::as_u64)
                    .ok_or(RpcError::InvalidResponse)?;
                let err = entry.get("err").ok_or(RpcError::InvalidResponse)?;
                let block_time = match entry.get("blockTime") {
                    Some(Value::Null) => None,
                    Some(value) => Some(value.as_i64().ok_or(RpcError::InvalidResponse)?),
                    None => return Err(RpcError::InvalidResponse),
                };
                Ok(SignatureInfo {
                    signature: signature.to_owned(),
                    slot,
                    err: (!err.is_null()).then(|| err.clone()),
                    block_time,
                })
            })
            .collect()
    }

    async fn transaction(&self, signature: &str) -> Result<Option<Value>, RpcError> {
        if !canonical_base58(signature, 64) {
            return Err(RpcError::InvalidResponse);
        }
        let result = self.request("getTransaction", json!([signature, {
            "encoding": "json", "maxSupportedTransactionVersion": 0, "commitment": "finalized"
        }])).await?;
        match result {
            Value::Null => Ok(None),
            Value::Object(_) => Ok(Some(result)),
            _ => Err(RpcError::InvalidResponse),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    // A real HTTP exchange without any public RPC or additional test dependencies.
    fn server(
        body: String,
        status: &str,
        extra_headers: &str,
    ) -> (String, std::thread::JoinHandle<Value>) {
        serve(body, status, extra_headers, false)
    }

    fn serve(
        body: String,
        status: &str,
        extra_headers: &str,
        chunked: bool,
    ) -> (String, std::thread::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}?api-key=never-log-this",
            listener.local_addr().unwrap()
        );
        let status = status.to_owned();
        let extra_headers = extra_headers.to_owned();
        let task = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut bytes = Vec::new();
            let (header_end, length) = loop {
                let mut chunk = [0; 4096];
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .unwrap()
                        .parse()
                        .unwrap();
                    break (end + 4, length);
                }
            };
            while bytes.len() < header_end + length {
                let mut chunk = [0; 4096];
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
            }
            let request = serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
            let response = if chunked {
                format!("HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\n{extra_headers}Connection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len())
            } else {
                format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}", body.len())
            };
            // A bounded client may close the socket before the entire oversized body is written.
            let _ = stream.write_all(response.as_bytes());
            request
        });
        (url, task)
    }

    fn reply(result: Value) -> String {
        json!({"jsonrpc":"2.0", "id":1, "result":result}).to_string()
    }
    fn sig() -> String {
        bs58::encode([7; 64]).into_string()
    }
    fn key() -> String {
        bs58::encode([8; 32]).into_string()
    }

    #[test]
    fn validates_urls_without_exposing_secrets() {
        for url in [
            "https://rpc.example/path?api-key=secret",
            "http://localhost:1234",
            "http://127.0.0.2:1234",
            "http://[::1]:1234",
        ] {
            assert!(HttpRpc::new(url).is_ok());
        }
        for url in [
            "http://rpc.example",
            "http://127.0.0.1.evil.example",
            "https://user:secret@rpc.example",
            "https://@rpc.example",
            "https://rpc.example/#secret",
            "file:///tmp/rpc",
            "not a url",
        ] {
            assert!(matches!(HttpRpc::new(url), Err(RpcError::InvalidResponse)));
        }
    }

    #[tokio::test]
    async fn finalized_raw_transaction_and_null_result() {
        for result in [Value::Null, json!({"slot":42})] {
            let (url, task) = server(reply(result.clone()), "200 OK", "");
            let got = HttpRpc::new(&url)
                .unwrap()
                .transaction(&sig())
                .await
                .unwrap();
            assert_eq!(got, (!result.is_null()).then_some(result));
            let request = task.join().unwrap();
            assert_eq!(request["method"], "getTransaction");
            assert_eq!(
                request["params"][1],
                json!({"encoding":"json", "maxSupportedTransactionVersion":0, "commitment":"finalized"})
            );
        }
    }

    #[tokio::test]
    async fn finalized_signature_pages_and_cursors() {
        let entry = json!({"signature":sig(), "slot":42, "err":null, "blockTime":1, "confirmationStatus":"finalized"});
        let (url, task) = server(reply(json!([entry])), "200 OK", "");
        let rpc = HttpRpc::new(&url).unwrap();
        let entries = rpc
            .signatures(&key(), Some(&sig()), Some(&sig()))
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].signature, sig());
        assert_eq!(entries[0].slot, 42);
        assert_eq!(entries[0].block_time, Some(1));
        assert!(entries[0].err.is_none());
        let request = task.join().unwrap();
        assert_eq!(
            request["params"][1],
            json!({"commitment":"finalized", "limit":50, "before":sig(), "until":sig()})
        );
        for result in [
            json!([{"signature":sig(), "slot":42, "err":null, "blockTime":1, "confirmationStatus":"confirmed"}]),
            json!(vec![entry; 51]),
        ] {
            let (url, task) = server(reply(result), "200 OK", "");
            assert_eq!(
                HttpRpc::new(&url)
                    .unwrap()
                    .signatures(&key(), None, None)
                    .await
                    .unwrap_err(),
                RpcError::InvalidResponse
            );
            task.join().unwrap();
        }
    }

    #[tokio::test]
    async fn signature_metadata_must_be_complete_and_finalized() {
        let valid = json!({"signature":sig(),"slot":42,"err":null,"blockTime":null,"confirmationStatus":"finalized"});
        let failure = json!({"InstructionError":[0,"Custom"]});
        let mut failed = valid.clone();
        failed["err"] = failure.clone();
        let (url, task) = server(reply(json!([failed])), "200 OK", "");
        let entries = HttpRpc::new(&url)
            .unwrap()
            .signatures(&key(), None, None)
            .await
            .unwrap();
        assert_eq!(entries[0].err, Some(failure));
        assert_eq!(entries[0].block_time, None);
        let request = task.join().unwrap();
        assert!(request["params"][1].get("before").is_none());
        assert!(request["params"][1].get("until").is_none());
        for (name, replacement) in [
            ("slot", json!(1.0)),
            ("signature", json!(key())),
            ("blockTime", json!(1.0)),
            ("confirmationStatus", Value::Null),
        ] {
            let mut entry = valid.clone();
            entry[name] = replacement;
            let (url, task) = server(reply(json!([entry])), "200 OK", "");
            assert_eq!(
                HttpRpc::new(&url)
                    .unwrap()
                    .signatures(&key(), None, None)
                    .await
                    .unwrap_err(),
                RpcError::InvalidResponse
            );
            task.join().unwrap();
        }
        for name in [
            "err",
            "slot",
            "signature",
            "blockTime",
            "confirmationStatus",
        ] {
            let mut entry = valid.clone();
            entry.as_object_mut().unwrap().remove(name);
            let (url, task) = server(reply(json!([entry])), "200 OK", "");
            assert_eq!(
                HttpRpc::new(&url)
                    .unwrap()
                    .signatures(&key(), None, None)
                    .await
                    .unwrap_err(),
                RpcError::InvalidResponse
            );
            task.join().unwrap();
        }
        let (url, task) = server(reply(json!(vec![valid; PAGE_SIZE])), "200 OK", "");
        assert_eq!(
            HttpRpc::new(&url)
                .unwrap()
                .signatures(&key(), None, None)
                .await
                .unwrap()
                .len(),
            PAGE_SIZE
        );
        task.join().unwrap();
    }

    #[tokio::test]
    async fn timeout_includes_the_response_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (release, wait) = std::sync::mpsc::channel();
        let task = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            assert!(stream.read(&mut [0; 8192]).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n")
                .unwrap();
            // Do not supply the body; the production ten-second deadline must fire.
            let _ = wait.recv_timeout(std::time::Duration::from_secs(15));
        });
        let started = std::time::Instant::now();
        let result = HttpRpc::new(&url).unwrap().transaction(&sig()).await;
        let _ = release.send(());
        task.join().unwrap();
        assert_eq!(result.unwrap_err(), RpcError::Transport);
        assert!(started.elapsed() >= std::time::Duration::from_secs(9));
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
    }

    #[tokio::test]
    async fn rejects_rpc_errors_wrong_ids_redirects_and_oversized_bodies() {
        for body in [
            "not-json".to_owned(),
            json!({"jsonrpc":"2.0", "id":2, "result":null}).to_string(),
            json!({"jsonrpc":"2.0", "id":1.0, "result":null}).to_string(),
            json!({"id":1,"result":null}).to_string(),
            json!({"jsonrpc":"2.0","id":1}).to_string(),
            json!({"jsonrpc":"2.0", "id":1, "error":{"message":"secret"}}).to_string(),
            " ".repeat(MAX_BODY_BYTES + 1),
        ] {
            let (url, task) = server(body, "200 OK", "");
            assert_eq!(
                HttpRpc::new(&url)
                    .unwrap()
                    .transaction(&sig())
                    .await
                    .unwrap_err(),
                RpcError::InvalidResponse
            );
            task.join().unwrap();
        }
        let (url, task) = serve(" ".repeat(MAX_BODY_BYTES + 1), "200 OK", "", true);
        assert_eq!(
            HttpRpc::new(&url)
                .unwrap()
                .transaction(&sig())
                .await
                .unwrap_err(),
            RpcError::InvalidResponse
        );
        task.join().unwrap();
        let (url, task) = server(
            String::new(),
            "302 Found",
            "Location: https://example.com/secret\r\n",
        );
        assert_eq!(
            HttpRpc::new(&url)
                .unwrap()
                .transaction(&sig())
                .await
                .unwrap_err(),
            RpcError::Transport
        );
        task.join().unwrap();
        let (url, task) = server(reply(json!(DEVNET_GENESIS_HASH)), "200 OK", "");
        assert_eq!(
            HttpRpc::new(&url).unwrap().genesis_hash().await.unwrap(),
            DEVNET_GENESIS_HASH
        );
        assert_eq!(task.join().unwrap()["method"], "getGenesisHash");
    }
}
