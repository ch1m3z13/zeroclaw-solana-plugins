#![cfg(all(not(target_family = "wasm"), feature = "native-http"))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};
use zeroclaw_solana_core::rpc::{NativeHttpTransport, RpcClient, Transport};

/// One bounded local HTTP exchange; a broken client cannot hang the test runner.
fn serve_once(
    status: &str,
    extra_headers: &str,
    body: &str,
) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    );
    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "HTTP client did not connect");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            let len = stream.read(&mut buffer).unwrap();
            assert!(len > 0, "client closed before sending the complete request");
            request.extend_from_slice(&buffer[..len]);
            assert!(request.len() < 64 * 1024);
            if let Some(header_end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let content_length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= header_end + 4 + content_length {
                    break;
                }
            }
        }
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8(request).unwrap()
    });
    (url, handle)
}

#[test]
fn rpc_new_uses_native_http_and_sends_json_and_bearer_header() {
    let (url, server) = serve_once(
        "200 OK",
        "",
        r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#,
    );
    let client = RpcClient::new(
        format!("{url}/rpc?api-key=url-secret"),
        Some("header-secret".into()),
    );
    assert_eq!(
        client.post_json("getHealth", None).unwrap(),
        serde_json::json!({"ok": true})
    );
    let request = server.join().unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /rpc?api-key=url-secret HTTP/1.1"));
    let headers = headers.to_ascii_lowercase();
    assert!(headers.contains("content-type: application/json"));
    assert!(headers.contains("authorization: bearer header-secret"));
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["method"], "getHealth");
    assert_eq!(body["jsonrpc"], "2.0");
}

#[test]
fn http_errors_do_not_include_response_body_url_or_credentials() {
    for status in [
        "401 Unauthorized",
        "429 Too Many Requests",
        "500 Internal Server Error",
    ] {
        let (url, server) = serve_once(status, "", "url-secret header-secret response-secret");
        let error = NativeHttpTransport::new()
            .post(
                &format!("{url}/url-secret?key=url-secret"),
                Some("header-secret"),
                b"{}",
            )
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error, format!("http: status {}", &status[..3]));
    }
}

#[test]
fn redirects_are_not_followed() {
    let destination = TcpListener::bind("127.0.0.1:0").unwrap();
    destination.set_nonblocking(true).unwrap();
    let headers = format!(
        "Location: http://{}/credential-leak\r\n",
        destination.local_addr().unwrap()
    );
    let (url, server) = serve_once("302 Found", &headers, "response-secret");
    let error = NativeHttpTransport::new()
        .post(&url, Some("header-secret"), b"{}")
        .unwrap_err();
    server.join().unwrap();
    assert_eq!(error, "http: status 302");
    assert_eq!(
        destination.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn invalid_urls_and_headers_are_redacted() {
    let transport = NativeHttpTransport::new();
    for (url, key) in [
        ("not a URL?api-key=url-secret", "header-secret"),
        (
            "http://127.0.0.1:1/?api-key=url-secret",
            "header-secret\r\ninjected: secret",
        ),
    ] {
        assert_eq!(
            transport.post(url, Some(key), b"{}").unwrap_err(),
            "http: request failed"
        );
    }
}
