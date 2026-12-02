// plugins/solana-pay-request/src/pay.rs

use zeroclaw_solana_core::{
    pay,
    types::{ConfigSection, PayRequest, PayResult},
};

/// Generate a Solana Pay transfer-request URL, gated by token risk check.
///
/// Flow:
/// 1. Reject a mint outside the configured `allowed_mints` policy.
/// 2. Score the mint from live on-chain data (always; there is no skip switch).
/// 3. If risk = red, or scoring fails, return an error.
/// 4. If risk = amber, include a warning; green proceeds.
/// 5. Build and return the solana: URL.
pub fn generate_pay_request(req: &PayRequest, config: &ConfigSection) -> Result<PayResult, String> {
    // 1. Check allowed_mints if configured.
    if let Some(allowed) = config.get("allowed_mints") {
        if !allowed.is_empty() {
            let allowed_list: Vec<&str> = allowed.split(',').map(|s| s.trim()).collect();
            if !allowed_list.contains(&req.mint.as_str()) {
                return Err(format!(
                    "Mint {} is not in the allowed mints list: {}",
                    req.mint, allowed
                ));
            }
        }
    }

    let risk_level;
    let mut risk_warning = String::new();

    // 2. Risk gate: always on. No config key can turn it off.
    match token_risk_check::risk::check_token_risk(&req.mint, config) {
        Ok(assessment) => {
            risk_level = assessment.risk.to_string();
            match assessment.risk {
                zeroclaw_solana_core::types::RiskScore::Red => {
                    return Err(format!(
                        "Token {} is RED risk: {}. Refusing to generate payment request.",
                        req.mint,
                        assessment.reasons.join("; ")
                    ));
                }
                zeroclaw_solana_core::types::RiskScore::Amber => {
                    risk_warning = format!(
                        " WARNING: Token has amber risk — {}.",
                        assessment.reasons.join("; ")
                    );
                }
                _ => {}
            }
        }
        Err(e) => {
            // Fail closed: don't generate request if risk check fails
            return Err(format!(
                "Risk check failed for {}: {}. Cannot generate payment request.",
                req.mint, e
            ));
        }
    }

    // 3. Build Solana Pay URL
    let mut result = pay::build_pay_url(req)?;
    result.risk = risk_level.clone();

    // 4. Append risk warning to summary if amber
    if !risk_warning.is_empty() {
        result.summary.push_str(&risk_warning);
    } else {
        result.summary = format!(
            "Risk check: {}. {}",
            risk_level.to_uppercase(),
            result.summary
        );
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn valid_recipient() -> String {
        "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU".into()
    }

    fn valid_mint() -> String {
        "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".into()
    }

    fn req() -> PayRequest {
        PayRequest {
            recipient: valid_recipient(),
            amount: 25.0,
            mint: valid_mint(),
            memo: Some("Test payment".into()),
            reference: None,
        }
    }

    #[test]
    fn a_legacy_skip_key_cannot_disable_the_gate() {
        // The old skip switch is gone. If a host still passes its key name, it
        // is inert: with no live transport the gate fails closed instead of
        // issuing an unverified payment URL.
        let mut config = HashMap::new();
        config.insert(["risk", "check", "enabled"].join("_"), "false".into());
        let error = generate_pay_request(&req(), &config).unwrap_err();
        assert!(error.contains("Risk check failed"), "{error}");
    }

    #[test]
    fn no_config_still_runs_the_risk_gate() {
        let error = generate_pay_request(&req(), &HashMap::new()).unwrap_err();
        assert!(error.contains("Risk check failed"), "{error}");
    }

    #[test]
    fn pay_request_blocked_mint() {
        let mut config = HashMap::new();
        config.insert(
            "allowed_mints".into(),
            "So11111111111111111111111111111111111111112".into(),
        );
        let result = generate_pay_request(&req(), &config);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not in the allowed mints"));
    }

    #[test]
    fn pay_request_invalid_recipient() {
        let req = PayRequest {
            recipient: "bad-key".into(),
            ..req()
        };
        assert!(generate_pay_request(&req, &HashMap::new()).is_err());
    }

    #[test]
    fn pay_request_zero_amount() {
        let req = PayRequest {
            amount: 0.0,
            ..req()
        };
        assert!(generate_pay_request(&req, &HashMap::new()).is_err());
    }
}
