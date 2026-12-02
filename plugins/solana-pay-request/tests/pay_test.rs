// plugins/solana-pay-request/tests/pay_test.rs

use std::collections::HashMap;
use zeroclaw_solana_core::pay::build_pay_url;
use zeroclaw_solana_core::types::{ConfigSection, PayRequest};

fn config() -> ConfigSection {
    HashMap::new()
}

#[test]
fn pay_url_basic() {
    let req = PayRequest {
        recipient: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU".into(),
        amount: 25.0,
        mint: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".into(),
        memo: Some("Invoice #412".into()),
        reference: None,
    };
    let result = build_pay_url(&req).unwrap();
    assert!(result.url.contains("solana:"));
    assert!(result.url.contains("amount=25"));
    assert!(result.url.contains("memo=Invoice%20%23412"));
}

#[test]
fn pay_url_with_reference() {
    let req = PayRequest {
        recipient: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU".into(),
        amount: 10.0,
        mint: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".into(),
        memo: None,
        reference: Some("9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM".into()),
    };
    let result = build_pay_url(&req).unwrap();
    assert!(result.url.contains("reference="));
}

// The risk gate always runs. A legacy skip key is inert, so with no live RPC
// transport the request fails closed rather than producing a payment URL.
#[test]
fn generate_request_cannot_skip_risk_check() {
    use solana_pay_request::pay::generate_pay_request;
    let req = PayRequest {
        recipient: "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU".into(),
        amount: 25.0,
        mint: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".into(),
        memo: Some("Table 4 payment".into()),
        reference: None,
    };
    let mut config = config();
    config.insert(["risk", "check", "enabled"].join("_"), "false".into());
    let error = generate_pay_request(&req, &config).unwrap_err();
    assert!(error.contains("Risk check failed"), "{error}");
}
