//! Real-world entities and the labels that tie addresses to them.

use serde::{Deserialize, Serialize};

use crate::address::Address;
use crate::claim::Claim;

/// What kind of service or actor an address belongs to. Determines whether tracing stops
/// there (see `docs/TRACING.md` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityCategory {
    Exchange,
    /// Issuer of a token (e.g. the USDT contract owner): issued tokens start there and
    /// redeemed tokens end there. An endpoint: the issuer can be asked for records.
    TokenIssuer,
    Mixer,
    Bridge,
    Dex,
    Defi,
    SwapService,
    PaymentProcessor,
    WalletService,
    MiningPool,
    Gambling,
    Darknet,
    Scam,
    Ransomware,
    Hack,
    TerroristFinancing,
    Sanctioned,
    Individual,
    /// Behaves like a service but we do not know which one.
    UnknownService,
}

impl EntityCategory {
    /// Human-readable name, e.g. "swap service".
    pub fn as_str(self) -> &'static str {
        match self {
            EntityCategory::Exchange => "exchange",
            EntityCategory::TokenIssuer => "token issuer",
            EntityCategory::Mixer => "mixer",
            EntityCategory::Bridge => "bridge",
            EntityCategory::Dex => "DEX",
            EntityCategory::Defi => "DeFi protocol",
            EntityCategory::SwapService => "swap service",
            EntityCategory::PaymentProcessor => "payment processor",
            EntityCategory::WalletService => "wallet service",
            EntityCategory::MiningPool => "mining pool",
            EntityCategory::Gambling => "gambling",
            EntityCategory::Darknet => "darknet market",
            EntityCategory::Scam => "scam",
            EntityCategory::Ransomware => "ransomware",
            EntityCategory::Hack => "hack / theft",
            EntityCategory::TerroristFinancing => "terrorist financing",
            EntityCategory::Sanctioned => "sanctioned",
            EntityCategory::Individual => "individual",
            EntityCategory::UnknownService => "unidentified service",
        }
    }

    /// Whether funds reaching this category are a lead (and tracing stops there by default).
    /// Custodial services and protocols are where an investigator acts next: request records,
    /// ask for a freeze, or continue on another chain. Wallets of perpetrators (ransomware,
    /// hacks, scams, terrorist financing) and individuals are not: the funds are followed
    /// through them, and the label is reported on the way.
    pub fn is_endpoint(self) -> bool {
        !matches!(
            self,
            EntityCategory::Individual
                | EntityCategory::Ransomware
                | EntityCategory::Hack
                | EntityCategory::Scam
                | EntityCategory::TerroristFinancing
        )
    }

    /// Whether funds can be followed through this kind of entity on-chain
    /// (value continues in another asset or on another chain).
    pub fn is_pass_through(self) -> bool {
        matches!(self, EntityCategory::Bridge | EntityCategory::Dex)
    }
}

/// A statement that an address belongs to an entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub address: Address,
    /// Entity name, e.g. "Binance". Empty when only the category is known.
    pub entity: String,
    pub category: EntityCategory,
    /// Always an `Attribution` (from a source) or an `Inference` (from behaviour).
    pub claim: Claim,
    /// Free-text note, e.g. "hot wallet 3".
    pub note: Option<String>,
}

/// Something that can say who an address belongs to. Implemented by the label index
/// (`ct-labels`) and by test doubles.
pub trait LabelLookup: Send + Sync {
    /// The single best label for `address`, if any.
    fn lookup(&self, address: &Address) -> Option<Label>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_issuers_are_endpoints_with_a_stable_name() {
        let c: EntityCategory = serde_json::from_str("\"token_issuer\"").unwrap();
        assert_eq!(c, EntityCategory::TokenIssuer);
        assert!(c.is_endpoint() && !c.is_pass_through());
        assert_eq!(c.as_str(), "token issuer");
    }
}
