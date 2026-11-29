//! Chain data adapters.
//!
//! Each data source implements a per-chain trait and converts its API responses into
//! `ct-core` types. Sources are free public APIs by default (see `docs/DATA_SOURCES.md`);
//! every adapter takes a base URL so a self-hosted node can be used instead.

pub mod account;
pub mod bitcoin;
pub mod blockscout;
pub mod error;
pub mod esplora;
#[cfg(test)]
mod fixtures;
pub mod http;
pub mod trongrid;
mod window;

pub use account::{AccountProvider, FallbackAccount};
pub use bitcoin::{BitcoinProvider, FallbackBitcoin};
pub use blockscout::Blockscout;
pub use error::{ProviderError, Result};
pub use esplora::Esplora;
pub use http::{HttpClient, HttpConfig, Transport};
pub use trongrid::TronGrid;

/// A Bitcoin provider using mempool.space with blockstream.info as fallback,
/// sharing one rate-limited HTTP client.
pub fn default_bitcoin_provider() -> Result<FallbackBitcoin> {
    let http = HttpClient::new(HttpConfig::default())?;
    Ok(FallbackBitcoin::new(vec![
        Box::new(Esplora::mempool_space(http.clone())),
        Box::new(Esplora::blockstream(http)),
    ]))
}
