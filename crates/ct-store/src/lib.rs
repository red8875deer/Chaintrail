//! Local SQLite storage.
//!
//! Free public APIs are rate limited, so every fetched object is cached on disk and reused.
//! Confirmed blockchain data never changes and is kept forever; volatile data (address
//! balances, the newest page of an address's history, unconfirmed spends) expires after
//! [`CachePolicy::volatile_ttl`]. See [`CachedBitcoin`] and [`CachedAccount`] (Ethereum,
//! Tron: final once deeper than the chain's safe confirmation depth) for the exact rules.

mod cached;
mod cached_account;
mod error;
mod store;

pub use cached::{CachePolicy, CacheStats, CachedBitcoin};
pub use cached_account::{CachedAccount, ETHEREUM_SAFE_DEPTH, TRON_SAFE_DEPTH, safe_depth};
pub use error::StoreError;
pub use store::{Store, app_data_dir};
