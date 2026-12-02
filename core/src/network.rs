use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SolanaNetwork {
    Devnet,
    MainnetBeta,
}

impl SolanaNetwork {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Devnet => "devnet",
            Self::MainnetBeta => "mainnet-beta",
        }
    }

    pub const fn usdc_mint(self) -> &'static str {
        match self {
            Self::Devnet => DEVNET_USDC_MINT,
            Self::MainnetBeta => MAINNET_USDC_MINT,
        }
    }

    pub const fn genesis_hash(self) -> &'static str {
        match self {
            Self::Devnet => DEVNET_GENESIS_HASH,
            Self::MainnetBeta => MAINNET_GENESIS_HASH,
        }
    }

    pub const fn default_rpc_url(self) -> &'static str {
        match self {
            Self::Devnet => "https://api.devnet.solana.com",
            Self::MainnetBeta => "https://api.mainnet-beta.solana.com",
        }
    }

    pub const fn test_mode(self) -> bool {
        matches!(self, Self::Devnet)
    }
}

impl fmt::Display for SolanaNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SolanaNetwork {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "devnet" => Ok(Self::Devnet),
            "mainnet-beta" => Ok(Self::MainnetBeta),
            _ => Err("SOLANA_NETWORK must be devnet or mainnet-beta"),
        }
    }
}

pub const DEVNET_USDC_MINT: &str = "4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU";
pub const MAINNET_USDC_MINT: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
pub const DEVNET_GENESIS_HASH: &str = "EtWTRABZaYq6iMfeYKouRu166VU2xqa1wcaWoxPkrZBG";
pub const MAINNET_GENESIS_HASH: &str = "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_bind_usdc_and_genesis_identity() {
        assert_eq!(SolanaNetwork::Devnet.as_str(), "devnet");
        assert_eq!(SolanaNetwork::Devnet.usdc_mint(), DEVNET_USDC_MINT);
        assert_eq!(SolanaNetwork::Devnet.genesis_hash(), DEVNET_GENESIS_HASH);
        assert_eq!(SolanaNetwork::MainnetBeta.as_str(), "mainnet-beta");
        assert_eq!(SolanaNetwork::MainnetBeta.usdc_mint(), MAINNET_USDC_MINT);
        assert_eq!(
            SolanaNetwork::MainnetBeta.genesis_hash(),
            "5eykt4UsFv8P8NJdTREpY1vzqKqZKvdpKuc147dw2N9d"
        );
        assert_eq!("mainnet-beta".parse(), Ok(SolanaNetwork::MainnetBeta));
        assert!("mainnet".parse::<SolanaNetwork>().is_err());
    }
}
