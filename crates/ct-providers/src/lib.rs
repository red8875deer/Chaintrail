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
pub mod tronscan;
mod window;

pub use account::{AccountProvider, FallbackAccount};
pub use bitcoin::{BitcoinProvider, FallbackBitcoin};
pub use blockscout::Blockscout;
pub use error::{ProviderError, Result};
pub use esplora::Esplora;
pub use http::{HttpClient, HttpConfig, Transport};
pub use trongrid::TronGrid;
pub use tronscan::Tronscan;

/// Minimum gap between requests to each free public account-chain source. Conservative:
/// eth.blockscout.com allowed 180 REST requests a minute without a key (Nov 2026);
/// api.trongrid.io and apilist.tronscanapi.com publish no keyless limit.
pub const PUBLIC_HOST_INTERVALS: &[(&str, std::time::Duration)] = &[
    ("eth.blockscout.com", std::time::Duration::from_millis(400)),
    // About 2 requests a second: a long trace at 3-5 a second was refused so often that it
    // took three times as long (2026-11-29). The client also slows a host down by itself
    // when it refuses (see `http`).
    ("api.trongrid.io", std::time::Duration::from_millis(500)),
    (
        "apilist.tronscanapi.com",
        std::time::Duration::from_millis(1000),
    ),
];

/// Hosts that compute some answers on demand and need longer than the default timeout:
/// eth.blockscout.com took 50 s to list the internal transactions of a 2019 transaction it
/// had not traced before (an empty list; Nov 2026), so every 30 s attempt timed out.
pub const PUBLIC_HOST_TIMEOUTS: &[(&str, std::time::Duration)] =
    &[("eth.blockscout.com", std::time::Duration::from_secs(120))];

/// The shared HTTP settings with [`PUBLIC_HOST_INTERVALS`] and [`PUBLIC_HOST_TIMEOUTS`]
/// applied.
pub fn public_http_config() -> HttpConfig {
    let mut config = HttpConfig::default();
    for (host, gap) in PUBLIC_HOST_INTERVALS {
        config.host_intervals.insert((*host).to_string(), *gap);
    }
    for (host, t) in PUBLIC_HOST_TIMEOUTS {
        config.host_timeouts.insert((*host).to_string(), *t);
    }
    config
}

/// One rate-limited client for every public source; clones share its limits, so pass clones
/// of one client to every provider of the app.
pub fn default_http_client() -> Result<HttpClient> {
    HttpClient::new(public_http_config())
}

/// Ethereum from eth.blockscout.com (the only keyless source with address history; the
/// wrapper lets a self-hosted source be added in front).
pub fn ethereum_provider(http: HttpClient) -> FallbackAccount {
    FallbackAccount::new(vec![Box::new(Blockscout::eth(http))])
}

/// Tron from api.trongrid.io with apilist.tronscanapi.com as fallback (for `account`,
/// `tx` and the tip; Tronscan cannot page history). `account` asks Tronscan first: it
/// counts activity exactly, TronGrid only up to one page. TronGrid takes TRC-20 rows' block
/// heights from Tronscan's transfer list (50 a request instead of one lookup each).
pub fn tron_provider(http: HttpClient) -> FallbackAccount {
    FallbackAccount::new(vec![
        Box::new(
            TronGrid::mainnet(http.clone()).with_tronscan_heights(
                "apilist.tronscanapi.com",
                "https://apilist.tronscanapi.com",
            ),
        ),
        Box::new(Tronscan::mainnet(http)),
    ])
    .with_account_order(&[1, 0])
}

/// [`ethereum_provider`] with its own [`default_http_client`].
pub fn default_ethereum_provider() -> Result<FallbackAccount> {
    Ok(ethereum_provider(default_http_client()?))
}

/// [`tron_provider`] with its own [`default_http_client`].
pub fn default_tron_provider() -> Result<FallbackAccount> {
    Ok(tron_provider(default_http_client()?))
}

/// A Bitcoin provider using mempool.space with blockstream.info as fallback,
/// sharing one rate-limited HTTP client.
pub fn default_bitcoin_provider() -> Result<FallbackBitcoin> {
    let http = HttpClient::new(HttpConfig::default())?;
    Ok(FallbackBitcoin::new(vec![
        Box::new(Esplora::mempool_space(http.clone())),
        Box::new(Esplora::blockstream(http)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_providers() {
        let eth = default_ethereum_provider().unwrap();
        assert_eq!(eth.chain(), ct_core::Chain::Ethereum);
        assert_eq!(eth.name(), "eth.blockscout.com");
        let tron = default_tron_provider().unwrap();
        assert_eq!(tron.chain(), ct_core::Chain::Tron);
        assert_eq!(tron.name(), "api.trongrid.io");
        let config = public_http_config();
        assert_eq!(
            config.host_timeouts["eth.blockscout.com"],
            std::time::Duration::from_secs(120)
        );
        assert_eq!(
            config.host_intervals["eth.blockscout.com"],
            std::time::Duration::from_millis(400)
        );
        assert!(config.user_agent.starts_with("chaintrail/"));
    }
}
