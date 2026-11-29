//! The SQLite database: opening, schema migrations, and raw access to the cache tables.
//!
//! This layer only stores and loads rows. Whether a row may be served (freshness, finality)
//! is decided by [`crate::CachedBitcoin`] and [`crate::CachedAccount`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ct_core::{AccountSummary, AccountTx, AddressSummary, HistoryPage, OutputSpend, UtxoTx};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::StoreError;

/// Schema migrations, applied in order. `PRAGMA user_version` holds how many have run.
/// Never change a migration that has been released; append a new one.
const MIGRATIONS: &[&str] = &[
    // 1: Bitcoin cache. `json` holds a serialised `ct-core` type; `fetched_at` is Unix ms.
    "CREATE TABLE btc_tx (
        txid       TEXT PRIMARY KEY NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL
    );
    CREATE TABLE btc_outspends (
        txid       TEXT PRIMARY KEY NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL
    );
    CREATE TABLE btc_address_summary (
        address    TEXT PRIMARY KEY NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL
    );
    -- One page of an address's confirmed history: a JSON array of txids, newest first.
    -- after_txid is '' for the newest page. The txs themselves live in btc_tx.
    CREATE TABLE btc_address_txs (
        address    TEXT NOT NULL,
        after_txid TEXT NOT NULL,
        txids      TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (address, after_txid)
    );",
    // 2: account-chain cache (Ethereum, Tron). `chain` is `Chain::as_str`; `json` a
    // serialised `ct-core` type; `fetched_at` Unix ms.
    "CREATE TABLE acct_tx (
        chain      TEXT NOT NULL,
        hash       TEXT NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (chain, hash)
    );
    CREATE TABLE acct_summary (
        chain      TEXT NOT NULL,
        address    TEXT NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (chain, address)
    );
    -- One page of an address's history of one asset ('' = native coin, else the token
    -- contract) from a cursor ('' = first page). final = 1: only blocks deeper than the
    -- chain's safe confirmation depth, served forever.
    CREATE TABLE acct_history (
        chain      TEXT NOT NULL,
        address    TEXT NOT NULL,
        asset      TEXT NOT NULL,
        cursor     TEXT NOT NULL,
        json       TEXT NOT NULL,
        final      INTEGER NOT NULL,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (chain, address, asset, cursor)
    );
    -- One page of an address's recent activity (newest first) from a cursor.
    CREATE TABLE acct_recent (
        chain      TEXT NOT NULL,
        address    TEXT NOT NULL,
        cursor     TEXT NOT NULL,
        json       TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (chain, address, cursor)
    );",
    // 3: reorganisation safety for the Bitcoin cache (`Finality`). finality = 1: every block
    // the row refers to was at least `BITCOIN_SAFE_DEPTH` below the tip when it was fetched
    // (served forever); 2: nearer the tip, or the tip was unknown (served while fresh);
    // 0: written before this column existed (see `CachedBitcoin`).
    "ALTER TABLE btc_tx ADD COLUMN finality INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE btc_outspends ADD COLUMN finality INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE btc_address_txs ADD COLUMN finality INTEGER NOT NULL DEFAULT 0;",
];

/// Whether a Bitcoin cache row is final (the `finality` column, migration 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finality {
    /// Written before finality was recorded.
    Unknown,
    /// Every block the row refers to was deep when it was fetched: served forever.
    Final,
    /// Near the tip when fetched (or the tip was unknown): served while fresh.
    NearTip,
}

impl Finality {
    pub(crate) fn of(deep: bool) -> Finality {
        if deep {
            Finality::Final
        } else {
            Finality::NearTip
        }
    }

    fn code(self) -> i64 {
        match self {
            Finality::Unknown => 0,
            Finality::Final => 1,
            Finality::NearTip => 2,
        }
    }

    fn from_code(code: i64) -> Finality {
        match code {
            1 => Finality::Final,
            2 => Finality::NearTip,
            _ => Finality::Unknown,
        }
    }
}

/// A cached row with its finality.
pub(crate) type FinalRow<T> = Option<(Cached<T>, Finality)>;

/// Handle to the local database. Cheap to clone; clones share one connection.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

/// A stored value and when it was fetched from the network.
pub(crate) struct Cached<T> {
    pub(crate) value: T,
    /// Unix milliseconds.
    pub(crate) fetched_at: i64,
}

impl<T> Cached<T> {
    /// Whether the value is younger than `ttl`. A timestamp in the future (the clock moved
    /// backwards) counts as stale.
    pub(crate) fn is_fresh(&self, ttl: Duration) -> bool {
        let age = now_ms() - self.fetched_at;
        age >= 0 && (age as u128) < ttl.as_millis()
    }
}

impl Store {
    /// Open (or create) the database at `path`, creating parent directories as needed.
    /// Uses WAL mode and brings the schema up to date.
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        // Another process (CLI and app) may hold the write lock briefly.
        conn.busy_timeout(Duration::from_secs(5))?;
        let mode: String =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            tracing::warn!(mode, "SQLite WAL mode unavailable for the cache");
        }
        // Safe with WAL: a power cut can lose the last writes, never corrupt the file.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    /// A private in-memory database, discarded when the last clone is dropped.
    pub fn open_in_memory() -> Result<Store, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    /// `<platform local data dir>/chaintrail/cache.sqlite`, e.g.
    /// `~/.local/share/chaintrail/cache.sqlite` on Linux. `None` if the platform directory
    /// cannot be determined.
    pub fn default_path() -> Option<PathBuf> {
        Some(app_data_dir()?.join("cache.sqlite"))
    }

    fn init(mut conn: Connection) -> Result<Store, StoreError> {
        migrate(&mut conn)?;
        Ok(Store {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Run blocking database work on Tokio's blocking thread pool.
    pub(crate) async fn run<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        F: FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        let store = self.clone();
        tokio::task::spawn_blocking(move || f(&store)).await?
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock cannot leave SQLite inconsistent (an open
        // transaction is rolled back when dropped), so a poisoned lock is still usable.
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A cached tx with when it was fetched and its finality.
    pub(crate) fn get_tx(&self, txid: &str) -> Result<FinalRow<UtxoTx>, StoreError> {
        load_final(&self.conn(), "btc_tx", "txid", txid)
    }

    pub(crate) fn put_tx(&self, txid: &str, tx: &UtxoTx, f: Finality) -> Result<(), StoreError> {
        save_final(&self.conn(), "btc_tx", "txid", txid, tx, f)
    }

    pub(crate) fn get_outspends(
        &self,
        txid: &str,
    ) -> Result<FinalRow<Vec<OutputSpend>>, StoreError> {
        load_final(&self.conn(), "btc_outspends", "txid", txid)
    }

    pub(crate) fn put_outspends(
        &self,
        txid: &str,
        spends: &[OutputSpend],
        f: Finality,
    ) -> Result<(), StoreError> {
        save_final(&self.conn(), "btc_outspends", "txid", txid, spends, f)
    }

    pub(crate) fn get_address_summary(
        &self,
        address: &str,
    ) -> Result<Option<Cached<AddressSummary>>, StoreError> {
        load(&self.conn(), "btc_address_summary", "address", address)
    }

    pub(crate) fn put_address_summary(
        &self,
        address: &str,
        summary: &AddressSummary,
    ) -> Result<(), StoreError> {
        save(
            &self.conn(),
            "btc_address_summary",
            "address",
            address,
            summary,
        )
    }

    /// The txids of a cached history page (`after_txid` is `""` for the newest page) and
    /// its finality.
    pub(crate) fn get_address_page(
        &self,
        address: &str,
        after_txid: &str,
    ) -> Result<FinalRow<Vec<String>>, StoreError> {
        let row: Option<(String, i64, i64)> = self
            .conn()
            .query_row(
                "SELECT txids, fetched_at, finality FROM btc_address_txs
                 WHERE address = ?1 AND after_txid = ?2",
                params![address, after_txid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        row.map(|(json, fetched_at, f)| Ok((decode(&json, fetched_at)?, Finality::from_code(f))))
            .transpose()
    }

    /// Store a history page and each of its transactions (keyed by txid, with each one's
    /// finality) atomically. `f`: the page's finality (final when every tx on it is).
    pub(crate) fn put_address_page(
        &self,
        address: &str,
        after_txid: &str,
        txs: &[(String, UtxoTx, Finality)],
        f: Finality,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let db = conn.transaction()?;
        for (txid, tx, tx_f) in txs {
            save_final(&db, "btc_tx", "txid", txid, tx, *tx_f)?;
        }
        let txids: Vec<&str> = txs.iter().map(|(id, _, _)| id.as_str()).collect();
        db.execute(
            "INSERT OR REPLACE INTO btc_address_txs (address, after_txid, txids, fetched_at, finality)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                address,
                after_txid,
                serde_json::to_string(&txids)?,
                now_ms(),
                f.code()
            ],
        )?;
        db.commit()?;
        Ok(())
    }

    pub(crate) fn get_acct_tx(
        &self,
        chain: &str,
        hash: &str,
    ) -> Result<Option<Cached<AccountTx>>, StoreError> {
        load_rows(
            &self.conn(),
            "SELECT json, fetched_at FROM acct_tx WHERE chain = ?1 AND hash = ?2",
            &[chain, hash],
        )
    }

    pub(crate) fn put_acct_tx(
        &self,
        chain: &str,
        hash: &str,
        tx: &AccountTx,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR REPLACE INTO acct_tx (chain, hash, json, fetched_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![chain, hash, serde_json::to_string(tx)?, now_ms()],
        )?;
        Ok(())
    }

    pub(crate) fn get_acct_summary(
        &self,
        chain: &str,
        address: &str,
    ) -> Result<Option<Cached<AccountSummary>>, StoreError> {
        load_rows(
            &self.conn(),
            "SELECT json, fetched_at FROM acct_summary WHERE chain = ?1 AND address = ?2",
            &[chain, address],
        )
    }

    pub(crate) fn put_acct_summary(
        &self,
        chain: &str,
        address: &str,
        summary: &AccountSummary,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR REPLACE INTO acct_summary (chain, address, json, fetched_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![chain, address, serde_json::to_string(summary)?, now_ms()],
        )?;
        Ok(())
    }

    /// A cached history page and whether it is final.
    pub(crate) fn get_acct_history(
        &self,
        chain: &str,
        address: &str,
        asset: &str,
        cursor: &str,
    ) -> Result<Option<(Cached<HistoryPage>, bool)>, StoreError> {
        let row: Option<(String, i64, bool)> = self
            .conn()
            .query_row(
                "SELECT json, fetched_at, final FROM acct_history
                 WHERE chain = ?1 AND address = ?2 AND asset = ?3 AND cursor = ?4",
                params![chain, address, asset, cursor],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        row.map(|(json, at, fin)| Ok((decode(&json, at)?, fin)))
            .transpose()
    }

    pub(crate) fn put_acct_history(
        &self,
        key: [&str; 4],
        page: &HistoryPage,
        is_final: bool,
    ) -> Result<(), StoreError> {
        let [chain, address, asset, cursor] = key;
        self.conn().execute(
            "INSERT OR REPLACE INTO acct_history
             (chain, address, asset, cursor, json, final, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                chain,
                address,
                asset,
                cursor,
                serde_json::to_string(page)?,
                is_final,
                now_ms()
            ],
        )?;
        Ok(())
    }

    pub(crate) fn get_acct_recent(
        &self,
        chain: &str,
        address: &str,
        cursor: &str,
    ) -> Result<Option<Cached<HistoryPage>>, StoreError> {
        load_rows(
            &self.conn(),
            "SELECT json, fetched_at FROM acct_recent
             WHERE chain = ?1 AND address = ?2 AND cursor = ?3",
            &[chain, address, cursor],
        )
    }

    pub(crate) fn put_acct_recent(
        &self,
        chain: &str,
        address: &str,
        cursor: &str,
        page: &HistoryPage,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT OR REPLACE INTO acct_recent (chain, address, cursor, json, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                chain,
                address,
                cursor,
                serde_json::to_string(page)?,
                now_ms()
            ],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn execute_for_test(&self, sql: &str) {
        self.conn().execute_batch(sql).expect("test SQL failed");
    }
}

/// Current time as Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn decode<T: DeserializeOwned>(json: &str, fetched_at: i64) -> Result<Cached<T>, StoreError> {
    Ok(Cached {
        value: serde_json::from_str(json)?,
        fetched_at,
    })
}

/// Load a `(key, json, fetched_at)` row. `table` and `key_col` are trusted identifiers.
fn load<T: DeserializeOwned>(
    conn: &Connection,
    table: &str,
    key_col: &str,
    key: &str,
) -> Result<Option<Cached<T>>, StoreError> {
    let row: Option<(String, i64)> = conn
        .query_row(
            &format!("SELECT json, fetched_at FROM {table} WHERE {key_col} = ?1"),
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(json, fetched_at)| decode(&json, fetched_at))
        .transpose()
}

/// Load a `(key, json, fetched_at, finality)` row. `table` and `key_col` are trusted
/// identifiers.
fn load_final<T: DeserializeOwned>(
    conn: &Connection,
    table: &str,
    key_col: &str,
    key: &str,
) -> Result<FinalRow<T>, StoreError> {
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            &format!("SELECT json, fetched_at, finality FROM {table} WHERE {key_col} = ?1"),
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    row.map(|(json, fetched_at, f)| Ok((decode(&json, fetched_at)?, Finality::from_code(f))))
        .transpose()
}

/// Insert or replace a `(key, json, fetched_at, finality)` row, stamped with the current
/// time.
fn save_final<T: Serialize + ?Sized>(
    conn: &Connection,
    table: &str,
    key_col: &str,
    key: &str,
    value: &T,
    f: Finality,
) -> Result<(), StoreError> {
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO {table} ({key_col}, json, fetched_at, finality) VALUES (?1, ?2, ?3, ?4)"
        ),
        params![key, serde_json::to_string(value)?, now_ms(), f.code()],
    )?;
    Ok(())
}

/// Load a `(json, fetched_at)` row selected by `sql` with string parameters.
fn load_rows<T: DeserializeOwned>(
    conn: &Connection,
    sql: &str,
    keys: &[&str],
) -> Result<Option<Cached<T>>, StoreError> {
    let row: Option<(String, i64)> = conn
        .query_row(sql, rusqlite::params_from_iter(keys.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    row.map(|(json, fetched_at)| decode(&json, fetched_at))
        .transpose()
}

/// Insert or replace a `(key, json, fetched_at)` row, stamped with the current time.
fn save<T: Serialize + ?Sized>(
    conn: &Connection,
    table: &str,
    key_col: &str,
    key: &str,
    value: &T,
) -> Result<(), StoreError> {
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO {table} ({key_col}, json, fetched_at) VALUES (?1, ?2, ?3)"
        ),
        params![key, serde_json::to_string(value)?, now_ms()],
    )?;
    Ok(())
}

/// Bring the schema up to date. Runs in one IMMEDIATE transaction so two processes opening
/// the same file cannot both apply a migration.
fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let supported = MIGRATIONS.len() as i64;
    let db = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found > supported {
        return Err(StoreError::SchemaTooNew { found, supported });
    }
    if found < supported {
        for sql in &MIGRATIONS[found.max(0) as usize..] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", supported)?;
    }
    db.commit()?;
    Ok(())
}

// The platform's local application-data directory, at the same locations as
// `dirs::data_local_dir()`. Written out here because `dirs` pulls in an MPL-2.0 crate
// (`option-ext`), and dependencies must be MIT/Apache/BSD-style.

/// ChainTrail's folder in the platform's local data directory (cache, user labels).
pub fn app_data_dir() -> Option<PathBuf> {
    Some(data_local_dir()?.join("chaintrail"))
}

#[cfg(windows)]
fn data_local_dir() -> Option<PathBuf> {
    absolute(std::env::var_os("LOCALAPPDATA")?)
}

#[cfg(target_os = "macos")]
fn data_local_dir() -> Option<PathBuf> {
    Some(absolute(std::env::var_os("HOME")?)?.join("Library/Application Support"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn data_local_dir() -> Option<PathBuf> {
    xdg_data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

#[cfg(not(any(windows, unix)))]
fn data_local_dir() -> Option<PathBuf> {
    None
}

/// XDG base directory rule: `$XDG_DATA_HOME` if absolute, else `$HOME/.local/share`.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_home(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    xdg_data_home
        .and_then(absolute)
        .or_else(|| Some(absolute(home?)?.join(".local/share")))
}

#[cfg(any(unix, windows))]
fn absolute(p: std::ffi::OsString) -> Option<PathBuf> {
    let p = PathBuf::from(p);
    p.is_absolute().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_version(store: &Store) -> i64 {
        store
            .conn()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn migrations_set_user_version() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(user_version(&store), MIGRATIONS.len() as i64);
        // Running again is a no-op.
        migrate(&mut store.conn()).unwrap();
        assert_eq!(user_version(&store), MIGRATIONS.len() as i64);
    }

    #[test]
    fn version_1_database_is_upgraded_in_place() {
        // A cache written by a release with only the Bitcoin tables.
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO btc_tx (txid, json, fetched_at) VALUES ('a', '{}', 1)",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);
        // Old rows are kept; the new tables exist.
        let n: i64 = conn
            .query_row("SELECT count(*) FROM btc_tx", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        conn.execute_batch("SELECT * FROM acct_history; SELECT * FROM acct_tx;")
            .unwrap();
    }

    #[test]
    fn newer_schema_rejected() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 999).unwrap();
        assert!(matches!(
            migrate(&mut conn),
            Err(StoreError::SchemaTooNew { found: 999, .. })
        ));
    }

    #[test]
    fn freshness() {
        let row = |fetched_at| Cached {
            value: (),
            fetched_at,
        };
        let now = now_ms();
        assert!(row(now).is_fresh(Duration::from_secs(60)));
        assert!(!row(now).is_fresh(Duration::ZERO));
        assert!(!row(now - 120_000).is_fresh(Duration::from_secs(60)));
        // Clock moved backwards: treat as stale.
        assert!(!row(now + 3_600_000).is_fresh(Duration::from_secs(60)));
    }

    #[test]
    fn default_path_layout() {
        if let Some(p) = Store::default_path() {
            assert!(p.is_absolute());
            assert!(p.ends_with("chaintrail/cache.sqlite"));
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn xdg_rules() {
        let s = |v: &str| Some(std::ffi::OsString::from(v));
        assert_eq!(
            xdg_data_home(s("/data"), s("/home/u")),
            Some(PathBuf::from("/data"))
        );
        // Relative XDG_DATA_HOME is ignored, as the spec requires.
        assert_eq!(
            xdg_data_home(s("rel"), s("/home/u")),
            Some(PathBuf::from("/home/u/.local/share"))
        );
        assert_eq!(
            xdg_data_home(None, s("/home/u")),
            Some(PathBuf::from("/home/u/.local/share"))
        );
        assert_eq!(xdg_data_home(None, None), None);
        assert_eq!(xdg_data_home(None, s("")), None);
    }
}
