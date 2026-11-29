//! Account-chain (Ethereum, Tron) data access, independent of the source.
//!
//! Tracing on an account chain follows an address's own history of one asset in chain
//! order (ADR-0012): the trace engine pages through [`AccountProvider::history`] from the
//! oldest movement, rebuilding the balance so it can tell which outgoing transfers carried
//! the traced funds.

use async_trait::async_trait;
use ct_core::{AccountSummary, AccountTx, Address, Chain, HistoryPage};

use crate::error::{ProviderError, Result};

/// Everything the account-chain tracer needs from a data source.
#[async_trait]
pub trait AccountProvider: Send + Sync {
    /// Short name for messages and provenance, e.g. "eth.blockscout.com".
    fn name(&self) -> &str;

    /// The chain this source serves.
    fn chain(&self) -> Chain;

    /// Height of the latest block.
    async fn tip_height(&self) -> Result<u64>;

    /// Facts about an address: contract or not, activity counts, native balance.
    async fn account(&self, address: &Address) -> Result<AccountSummary>;

    /// One page of the address's history of one asset, **oldest first**: transfers of the
    /// native coin (`token: None`; top-level and internal transfers, plus the fees the address
    /// paid) or of one token contract. Pass the previous page's `next` to continue; `None`
    /// starts at the address's first movement. Failed transactions move nothing (only their
    /// fee is reported). Pages are at most a few hundred movements.
    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage>;

    /// A transaction with every value movement in it (native, internal and token transfers).
    async fn tx(&self, hash: &str) -> Result<AccountTx>;

    /// One page of the address's movements of every asset (native, internal and token
    /// transfers), **newest first**, for showing its activity. Pass the previous page's `next`
    /// to continue. Fees are not needed here (leave `fees` empty).
    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage>;
}

/// Validate a transaction hash for `chain` and return it normalised: Ethereum `0x` + 64
/// lowercase hex; Tron 64 lowercase hex (no prefix).
pub fn normalize_tx_hash(chain: Chain, hash: &str) -> Result<String> {
    let t = hash.trim();
    let body = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if body.len() != 64 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProviderError::InvalidInput(format!(
            "not a transaction hash (expected 64 hex characters): {hash}"
        )));
    }
    let body = body.to_ascii_lowercase();
    match chain {
        Chain::Ethereum => Ok(format!("0x{body}")),
        Chain::Tron => Ok(body),
        Chain::Bitcoin => Err(ProviderError::InvalidInput(
            "Bitcoin is not an account chain".into(),
        )),
    }
}

/// Fails unless `address` is on `chain`.
pub fn require_chain(chain: Chain, address: &Address) -> Result<()> {
    if address.chain() == chain {
        Ok(())
    } else {
        Err(ProviderError::InvalidInput(format!(
            "{address} is a {} address, not {chain}",
            address.chain()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_hashes_per_chain() {
        let h = "AB".repeat(32);
        assert_eq!(
            normalize_tx_hash(Chain::Ethereum, &h).unwrap(),
            format!("0x{}", "ab".repeat(32))
        );
        assert_eq!(
            normalize_tx_hash(Chain::Ethereum, &format!("0x{h}")).unwrap(),
            format!("0x{}", "ab".repeat(32))
        );
        assert_eq!(normalize_tx_hash(Chain::Tron, &h).unwrap(), "ab".repeat(32));
        assert!(normalize_tx_hash(Chain::Tron, "0x1234").is_err());
        assert!(normalize_tx_hash(Chain::Bitcoin, &h).is_err());
    }
}
