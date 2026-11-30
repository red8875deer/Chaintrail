//! Local SQLite storage.
//!
//! Free public APIs are rate limited, so every fetched object is cached on disk and reused.
//! Blockchain data deeper than the chain's safe confirmation depth ([`safe_depth`]) when it
//! was fetched cannot be reorganised away and is kept forever; everything else (address
//! balances, the newest page of an address's history, data near the tip, unconfirmed
//! spends) expires after [`CachePolicy::volatile_ttl`]. See [`CachedBitcoin`] and
//! [`CachedAccount`] (Ethereum, Tron) for the exact rules.

mod cached;
mod cached_account;
mod error;
mod store;

pub use cached::{BITCOIN_SAFE_DEPTH, CachePolicy, CacheStats, CachedBitcoin};
pub use cached_account::{CachedAccount, ETHEREUM_SAFE_DEPTH, TRON_SAFE_DEPTH, safe_depth};
pub use error::StoreError;
pub use store::{Store, app_data_dir};
