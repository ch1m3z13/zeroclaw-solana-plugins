use std::time::Duration;

// No Debug: the database and RPC URLs may contain credentials.
pub struct WorkerConfig {
    pub database_url: String,
    pub rpc_url: String,
    pub poll_interval: Duration,
}

impl WorkerConfig {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(format!("{name} must contain valid Unicode")),
        })
    }

    fn from_lookup(
        lookup: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Self, String> {
        let database_url = lookup("DATABASE_URL")?
            .filter(|value| !value.trim().is_empty())
            .ok_or("DATABASE_URL is required")?;
        let rpc_url =
            lookup("SOLANA_RPC_URL")?.unwrap_or_else(|| "https://api.devnet.solana.com".into());
        let poll_ms = lookup("WORKER_POLL_MS")?
            .unwrap_or_else(|| "1000".into())
            .parse::<u64>()
            .map_err(|_| "WORKER_POLL_MS must be an integer from 250 to 60000")?;
        if !(250..=60000).contains(&poll_ms) {
            return Err("WORKER_POLL_MS must be an integer from 250 to 60000".into());
        }
        // HttpRpc performs full URL restrictions before any connection is made.
        if rpc_url.trim().is_empty()
            || rpc_url.trim() != rpc_url
            || rpc_url.chars().any(char::is_whitespace)
        {
            return Err(
                "SOLANA_RPC_URL must be a valid HTTPS URL (HTTP loopback is allowed for testing)"
                    .into(),
            );
        }
        Ok(Self {
            database_url,
            rpc_url,
            poll_interval: Duration::from_millis(poll_ms),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_configuration_does_not_require_oidc_and_has_no_live_network_switch() {
        let config = WorkerConfig::from_lookup(|key| {
            Ok((key == "DATABASE_URL").then(|| "postgres://worker@localhost/hosted".into()))
        })
        .unwrap();
        assert_eq!(config.rpc_url, "https://api.devnet.solana.com");
        assert_eq!(config.poll_interval, Duration::from_secs(1));
        assert!(WorkerConfig::from_lookup(|_| Ok(None)).is_err());
        for value in ["0", "249", "60001", "secret"] {
            let error = WorkerConfig::from_lookup(|key| {
                Ok(match key {
                    "DATABASE_URL" => Some("db".into()),
                    "WORKER_POLL_MS" => Some(value.into()),
                    _ => None,
                })
            })
            .err()
            .unwrap();
            assert!(!error.contains("secret"));
        }
    }
}
