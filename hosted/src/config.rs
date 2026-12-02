use std::{collections::HashSet, net::SocketAddr};
use zeroclaw_solana_core::network::SolanaNetwork;

/// Hosted service configuration. Deliberately not `Debug`: the database URL may contain secrets.
#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub bind: SocketAddr,
    pub oidc_issuer: String,
    pub oidc_audience: String,
    pub oidc_jwks_url: String,
    pub operator_subjects: HashSet<String>,
    pub frontend_origin: String,
    pub network: SolanaNetwork,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(format!("{name} must contain valid Unicode"))
            }
        })
    }

    fn from_lookup(
        lookup: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Self, String> {
        let required = |name: &str| -> Result<String, String> {
            lookup(name)?
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| format!("{name} is required and must not be empty"))
        };
        let database_url = required("DATABASE_URL")?;
        let bind = lookup("BIND_ADDR")?
            .unwrap_or_else(|| "127.0.0.1:8080".into())
            .parse()
            .map_err(|_| "BIND_ADDR must be a valid socket address".to_string())?;
        let frontend_origin = validate_frontend_origin(&required("FRONTEND_ORIGIN")?)?;
        let network = required("SOLANA_NETWORK")?
            .parse::<SolanaNetwork>()
            .map_err(str::to_owned)?;
        let oidc_issuer = required("OIDC_ISSUER")?;
        let oidc_audience = required("OIDC_AUDIENCE")?;
        let oidc_jwks_url = required("OIDC_JWKS_URL")?;
        validate_https_url(&oidc_issuer, "OIDC_ISSUER", false)?;
        validate_https_url(&oidc_jwks_url, "OIDC_JWKS_URL", true)?;
        let operator_subjects = lookup("OPERATOR_SUBJECTS")?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|subject| !subject.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(Self {
            database_url,
            bind,
            oidc_issuer,
            oidc_audience,
            oidc_jwks_url,
            operator_subjects,
            frontend_origin,
            network,
        })
    }
}

/// Canonical application origin used in wallet proofs and checkout links.
/// HTTP is allowed only for explicit loopback development hosts.
pub fn validate_frontend_origin(value: &str) -> Result<String, String> {
    let invalid = || {
        "FRONTEND_ORIGIN must be an HTTPS origin (HTTP loopback is allowed for development), without credentials, path, query, or fragment".to_owned()
    };
    let url = reqwest::Url::parse(value).map_err(|_| invalid())?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if value.len() > 512
        || value.trim() != value
        || value.chars().any(char::is_whitespace)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
    {
        return Err(invalid());
    }
    Ok(url.origin().ascii_serialization())
}

pub(crate) fn validate_https_url(value: &str, name: &str, allow_query: bool) -> Result<(), String> {
    let invalid = || format!("{name} must be an HTTPS URL without credentials or a fragment");
    let url = reqwest::Url::parse(value).map_err(|_| invalid())?;
    if value.trim() != value
        || value.chars().any(char::is_whitespace)
        || url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (!allow_query && url.query().is_some())
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn values() -> HashMap<&'static str, String> {
        HashMap::from([
            ("DATABASE_URL", "postgres://user:secret@localhost/db".into()),
            ("FRONTEND_ORIGIN", "https://pay.example/".into()),
            ("SOLANA_NETWORK", "devnet".into()),
            ("OIDC_ISSUER", "https://issuer.example/tenant/".into()),
            ("OIDC_AUDIENCE", "hosted-api".into()),
            ("OIDC_JWKS_URL", "https://issuer.example/keys".into()),
        ])
    }

    fn parse(values: &HashMap<&str, String>) -> Result<Config, String> {
        Config::from_lookup(|name| Ok(values.get(name).cloned()))
    }

    #[test]
    fn defaults_preserve_exact_issuer_and_no_operator() {
        let config = parse(&values()).unwrap();
        assert_eq!(config.bind, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(config.oidc_issuer, "https://issuer.example/tenant/");
        assert_eq!(config.network, SolanaNetwork::Devnet);
        assert_eq!(config.frontend_origin, "https://pay.example");
        assert!(config.operator_subjects.is_empty());
    }

    #[test]
    fn mainnet_profile_is_explicit_and_unknown_profiles_are_rejected() {
        let mut entries = values();
        entries.insert("SOLANA_NETWORK", "mainnet-beta".into());
        assert_eq!(parse(&entries).unwrap().network, SolanaNetwork::MainnetBeta);
        entries.insert("SOLANA_NETWORK", "mainnet".into());
        assert!(parse(&entries).is_err());
    }

    #[test]
    fn explicit_bind_and_subject_allowlist() {
        let mut values = values();
        values.insert("BIND_ADDR", "[::1]:9090".into());
        values.insert(
            "OPERATOR_SUBJECTS",
            " provider|123,sub-2,,provider|123 ".into(),
        );
        let config = parse(&values).unwrap();
        assert_eq!(config.bind, "[::1]:9090".parse().unwrap());
        assert_eq!(
            config.operator_subjects,
            HashSet::from(["provider|123".into(), "sub-2".into()])
        );
    }

    #[test]
    fn required_values_cannot_be_missing_or_blank() {
        for name in [
            "DATABASE_URL",
            "FRONTEND_ORIGIN",
            "SOLANA_NETWORK",
            "OIDC_ISSUER",
            "OIDC_AUDIENCE",
            "OIDC_JWKS_URL",
        ] {
            let mut entries = values();
            entries.remove(name);
            assert!(parse(&entries).is_err(), "{name}");
            entries.insert(name, "  ".into());
            assert!(parse(&entries).is_err(), "{name}");
        }
    }

    #[test]
    fn rejects_unsafe_urls_without_echoing_secrets() {
        for name in ["OIDC_ISSUER", "OIDC_JWKS_URL"] {
            for value in [
                "http://issuer.example/",
                "https://user:secret@issuer.example/",
                "https://user@issuer.example/",
                "https://issuer.example/#fragment",
                " https://issuer.example/",
                "https://issuer.example/\n",
                "not-a-url",
            ] {
                let mut entries = values();
                entries.insert(name, value.into());
                let error = parse(&entries).err().unwrap();
                assert!(!error.contains("secret"));
            }
        }
        let mut entries = values();
        entries.insert("OIDC_ISSUER", "https://issuer.example/?query=1".into());
        assert!(parse(&entries).is_err());
        entries = values();
        entries.insert("BIND_ADDR", "invalid-secret".into());
        assert!(!parse(&entries).err().unwrap().contains("invalid-secret"));
    }

    #[test]
    fn frontend_origin_is_canonical_and_cannot_inject_a_message_or_link() {
        assert_eq!(
            validate_frontend_origin("https://PAY.EXAMPLE:443/").unwrap(),
            "https://pay.example"
        );
        for origin in [
            "http://localhost:8080",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
        ] {
            assert_eq!(validate_frontend_origin(origin).unwrap(), origin);
        }
        for origin in [
            "http://pay.example",
            "http://localhost.evil",
            "https://pay.example/path",
            "https://user:pass@pay.example",
            "https://pay.example/?a=1",
            "https://pay.example/#frag",
            "https://pay.example/\n",
            "javascript:alert(1)",
        ] {
            assert!(validate_frontend_origin(origin).is_err(), "{origin:?}");
        }
    }

    #[test]
    fn lookup_errors_are_not_treated_as_absent() {
        assert!(Config::from_lookup(|_| Err("invalid encoding".into())).is_err());
    }
}
