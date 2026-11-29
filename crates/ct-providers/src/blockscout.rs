//! Ethereum from a Blockscout explorer (eth.blockscout.com or a self-hosted Blockscout).
//!
//! Everything comes from Blockscout's REST API v2 (`/api/v2/...`), which needs no key and
//! allowed 180 requests a minute in Nov 2026. (Its Etherscan-compatible `/api` allowed only
//! about 10 requests per 15 minutes without a key, so it is used for one rare check only.)
//!
//! An address's movements are in three lists, each sorted by chain position and paged by
//! keyset (`next_page_params`), 50 rows a page:
//! - transactions (`/addresses/{a}/transactions`): oldest or newest first, with the
//!   transaction's position in its block, status and fee (the actual fee: gas used × the
//!   effective gas price for EIP-1559 transactions);
//! - internal transactions (`/addresses/{a}/internal-transactions`): newest first only, with
//!   transaction position and trace index;
//! - ERC-20 transfers (`/addresses/{a}/token-transfers?type=ERC-20[&token=…]`): newest first
//!   only, with the block-wide log index (no transaction position).
//!
//! A keyset can start at any block (built from a block number), so a page can begin at a
//! block boundary. Oldest-first history reads the newest-first lists down to the page's first
//! block; what was read is kept in memory (a few addresses), so the following pages need no
//! more requests. Pages end at block boundaries (see `crate::window`).
//!
//! Positions: native and internal transfers carry their transaction's position; token
//! transfers in a token history carry `tx_index` 0 and the block-wide log index as `index`,
//! which orders them exactly. In recent activity a token transfer takes its transaction's
//! position from the address's own transaction or internal rows, or a lookup when the block
//! holds movements of other transactions too.
//!
//! Checks:
//! - Blockscout fetches internal transactions after the blocks and still lacks them for
//!   many blocks below [`EARLY_GAPS_END`] (2015-2017): a native history page covering those
//!   blocks is checked (Etherscan-compatible status `"2"`) and refused as unavailable when
//!   they are missing. Later blocks are fetched within minutes (single blocks can stay
//!   unfetched for longer; such a gap is not detected).
//! - A transaction with an impossible gas use (below 21,000; Blockscout reports 0 for some
//!   2020 transactions) has an unknown fee: a page or transaction that needs that fee is
//!   refused as a bad response rather than giving a wrong balance.
//! - A keyset that the server did not apply (rows outside the requested range) is a bad
//!   response, never silently a restart from the newest row.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ct_core::{
    AccountSummary, AccountTx, Address, Amount, Asset, BlockRef, Chain, FeePayment, HistoryPage,
    TokenBalance, Transfer, TransferKind,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::account::{AccountProvider, normalize_tx_hash, require_chain};
use crate::error::{ProviderError, Result};
use crate::http::{HttpClient, Transport, get_json};
use crate::window::{self, Dir, Reach};

/// Most movements on one history page (whole blocks are kept together, so a page can hold a
/// little more when its last block is busy).
pub const HISTORY_PAGE_ROWS: usize = 500;
/// Most rows of one list read for one address in one block; a block with more is refused.
pub const MAX_ROWS_PER_BLOCK: usize = 5_000;
/// Most rows of a newest-first list read to reach the start of an oldest-first page; an
/// address with more (a busy service) is refused as too busy for this source.
pub const MAX_WALK_ROWS: usize = 10_000;
/// Blocks below this lack internal transactions on eth.blockscout.com in many places (every
/// million-block range of 0-4,000,000 reported status "2" in Nov 2026).
pub const EARLY_GAPS_END: u64 = 4_000_000;
/// Gas every Ethereum transaction uses at least (intrinsic gas).
const MIN_TX_GAS: u128 = 21_000;
/// Cursor tag: cursors from other sources are refused as unsupported.
const CURSOR_TAG: &str = "bs1";
/// Most pages of a transaction's token transfers or internal transactions read by `tx()`.
const MAX_TX_PAGES: usize = 20;
/// Newest-first lists kept in memory for oldest-first paging.
const WALK_MEMO_ENTRIES: usize = 8;
/// How long a list read to the newest row may be reused.
const WALK_MEMO_FRESH: Duration = Duration::from_secs(60);
/// Keyset fields the transaction list requires besides block and position (any value).
const TX_KEYSET_FILLER: &str = "&hash=0x0000000000000000000000000000000000000000000000000000000000000000&inserted_at=1970-01-01T00:00:00Z&value=0&fee=0";

pub struct Blockscout {
    name: String,
    /// Explorer root without trailing slash, e.g. `https://eth.blockscout.com`.
    base: String,
    http: Arc<dyn Transport>,
    page_rows: usize,
    memo: Mutex<Vec<Walk>>,
}

/// One list of one address read newest first, complete for blocks `lo..=hi` (`hi: None`: up
/// to the newest row when it was read).
#[derive(Clone)]
struct Walk {
    key: (String, List, Option<String>),
    /// Oldest first.
    rows: Vec<Row>,
    lo: u64,
    hi: Option<u64>,
    at: Instant,
}

impl Blockscout {
    pub fn new(name: impl Into<String>, base: impl Into<String>, http: HttpClient) -> Self {
        Self::with_transport(name, base, Arc::new(http))
    }

    /// The public Ethereum mainnet instance, eth.blockscout.com.
    pub fn eth(http: HttpClient) -> Self {
        Self::new("eth.blockscout.com", "https://eth.blockscout.com", http)
    }

    pub fn with_transport(
        name: impl Into<String>,
        base: impl Into<String>,
        http: Arc<dyn Transport>,
    ) -> Self {
        Blockscout {
            name: name.into(),
            base: base.into().trim_end_matches('/').to_string(),
            http,
            page_rows: HISTORY_PAGE_ROWS,
            memo: Mutex::new(Vec::new()),
        }
    }

    /// Most movements on one history page (at least 1).
    pub fn with_page_rows(mut self, rows: usize) -> Self {
        self.page_rows = rows.max(1);
        self
    }

    fn bad(&self, detail: impl Into<String>) -> ProviderError {
        ProviderError::BadResponse {
            source_name: self.name.clone(),
            detail: detail.into(),
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        get_json(
            self.http.as_ref(),
            &self.name,
            &format!("{}{}", self.base, path),
        )
        .await
    }

    // ---- address lists ---------------------------------------------------------------

    /// One page of a list. Rows outside the requested start (a keyset the server ignored)
    /// or out of order are a bad response.
    async fn list_page(
        &self,
        address: &Address,
        list: List,
        token: Option<&Address>,
        dir: Dir,
        start: &Start,
    ) -> Result<(Vec<Row>, Option<String>)> {
        let mut q: Vec<String> = Vec::new();
        if list == List::Internal && matches!(start, Start::Edge) {
            q.push("include_zero_value=false".into());
        }
        if list == List::Tokens {
            q.push("type=ERC-20".into());
            if let Some(t) = token {
                q.push(format!("token={t}"));
            }
        }
        if dir == Dir::Asc {
            if list != List::Txs {
                return Err(ProviderError::Unsupported(format!(
                    "{}: {list:?} oldest first",
                    self.name
                )));
            }
            q.push("sort=block_number&order=asc".into());
        }
        match start {
            Start::Edge => {}
            Start::Params(p) => q.push(p.clone()),
            // Asc: rows after (b - 1, any position), i.e. from block b.
            Start::Block(0) if dir == Dir::Asc => {}
            Start::Block(b) => q.push(match (list, dir) {
                (List::Txs, Dir::Asc) => {
                    format!("block_number={}&index=999999{TX_KEYSET_FILLER}", b - 1)
                }
                // Desc: rows before (b + 1, position 0), i.e. from block b down.
                (List::Txs, Dir::Desc) => {
                    format!("block_number={}&index=0{TX_KEYSET_FILLER}", b + 1)
                }
                (List::Internal, _) => format!(
                    "block_number={}&transaction_index=0&index=0&include_zero_value=false",
                    b + 1
                ),
                (List::Tokens, _) => format!("block_number={}&index=0", b + 1),
            }),
        }
        let path = format!("/api/v2/addresses/{address}/{}", list.path());
        let url = if q.is_empty() {
            path
        } else {
            format!("{path}?{}", q.join("&"))
        };
        let page: V2Page<serde_json::Value> = self.get(&url).await?;
        let mut rows = Vec::with_capacity(page.items.len());
        for item in page.items {
            let row = match list {
                List::Txs => {
                    let t: V2Tx = serde_json::from_value(item)
                        .map_err(|e| self.bad(format!("{url}: {e}")))?;
                    // A pending transaction has no block yet; it moves nothing so far.
                    if t.block_number.is_none() {
                        continue;
                    }
                    Row::Tx(t)
                }
                List::Internal => Row::Internal(
                    serde_json::from_value(item).map_err(|e| self.bad(format!("{url}: {e}")))?,
                ),
                List::Tokens => Row::Token(
                    serde_json::from_value(item).map_err(|e| self.bad(format!("{url}: {e}")))?,
                ),
            };
            rows.push(row);
        }
        if let Start::Block(b) = start {
            if let Some(r) = rows.iter().find(|r| !dir.within(*b, r.key())) {
                return Err(self.bad(format!(
                    "{url}: row in block {} outside the requested start {b}",
                    r.key()
                )));
            }
        }
        if rows.windows(2).any(|w| !dir.within(w[0].key(), w[1].key())) {
            return Err(self.bad(format!("{url}: rows out of order")));
        }
        let next = match page.next_page_params {
            Some(serde_json::Value::Object(p)) => Some(query_string(&p)),
            _ => None,
        };
        Ok((rows, next))
    }

    /// Read a list in `dir` from block `from` until a row is past block `until` (the last
    /// block wanted, in listing order) or the list ends. Returns the rows in listing order up to
    /// `until` and whether the list ended.
    async fn walk(
        &self,
        l: ListRef<'_>,
        dir: Dir,
        from: Option<u64>,
        until: Option<u64>,
        max_rows: usize,
    ) -> Result<(Vec<Row>, bool)> {
        let ListRef {
            address,
            list,
            token,
        } = l;
        let mut start = from.map_or(Start::Edge, Start::Block);
        let mut out = Vec::new();
        loop {
            let (rows, next) = self.list_page(address, list, token, dir, &start).await?;
            for r in rows {
                if until.is_some_and(|u| !dir.within(r.key(), u)) {
                    return Ok((out, false));
                }
                out.push(r);
            }
            match next {
                None => return Ok((out, true)),
                Some(p) => start = Start::Params(p),
            }
            if out.len() > max_rows {
                return Err(self.bad(format!(
                    "{address} has more than {max_rows} {} rows to read for one page; too \
                     busy for {}",
                    list.path(),
                    self.name
                )));
            }
        }
    }

    /// One page of a list in `dir` from block `from`, made complete for its last block when
    /// every row is in block `from`. Returns rows (listing order) and how far they reach.
    async fn list_window(
        &self,
        address: &Address,
        list: List,
        token: Option<&Address>,
        dir: Dir,
        from: Option<u64>,
    ) -> Result<(Vec<Row>, Reach)> {
        let start = from.map_or(Start::Edge, Start::Block);
        let (mut rows, next) = self.list_page(address, list, token, dir, &start).await?;
        let Some(next) = next else {
            return Ok((rows, Reach::End));
        };
        let last = rows.last().map(Row::key);
        match (last, from) {
            (Some(k), Some(f)) if k == f => {
                // Every row is in block `f`: read the rest of the block.
                let l = ListRef {
                    address,
                    list,
                    token,
                };
                let (more, _) = self
                    .walk_params(l, dir, next, f, MAX_ROWS_PER_BLOCK)
                    .await?;
                rows.extend(more);
                Ok((rows, window::complete_through(dir, Some(k), Some(f))))
            }
            (Some(k), _) => Ok((rows, window::complete_through(dir, Some(k), None))),
            (None, _) => Ok((rows, Reach::End)),
        }
    }

    /// Continue a list from keyset `params`, keeping rows of block `block` only.
    async fn walk_params(
        &self,
        l: ListRef<'_>,
        dir: Dir,
        params: String,
        block: u64,
        max_rows: usize,
    ) -> Result<(Vec<Row>, bool)> {
        let ListRef {
            address,
            list,
            token,
        } = l;
        let mut start = Start::Params(params);
        let mut out = Vec::new();
        loop {
            let (rows, next) = self.list_page(address, list, token, dir, &start).await?;
            for r in rows {
                if r.key() != block {
                    return Ok((out, false));
                }
                out.push(r);
            }
            if out.len() > max_rows {
                return Err(self.bad(format!(
                    "more than {max_rows} {} rows for {address} in block {block}",
                    list.path()
                )));
            }
            match next {
                None => return Ok((out, true)),
                Some(p) => start = Start::Params(p),
            }
        }
    }

    /// Rows of a newest-first list in blocks `lo..=hi` (`hi: None`: to the newest), oldest
    /// first, from memory when an earlier read covers them.
    async fn rows_between(
        &self,
        address: &Address,
        list: List,
        token: Option<&Address>,
        lo: u64,
        hi: Option<u64>,
    ) -> Result<Vec<Row>> {
        let key = (
            address.as_str().to_string(),
            list,
            token.map(|t| t.as_str().to_string()),
        );
        let covered = |w: &Walk| {
            w.key == key
                && w.lo <= lo
                && match (w.hi, hi) {
                    (None, None) => w.at.elapsed() < WALK_MEMO_FRESH,
                    (None, Some(_)) => true,
                    (Some(_), None) => false,
                    (Some(a), Some(b)) => a >= b,
                }
        };
        let hit = {
            let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
            match memo.iter().position(covered) {
                Some(i) => {
                    let w = memo.remove(i);
                    let rows = w
                        .rows
                        .iter()
                        .filter(|r| r.key() >= lo && hi.is_none_or(|h| r.key() <= h))
                        .cloned()
                        .collect::<Vec<_>>();
                    memo.push(w);
                    Some(rows)
                }
                None => None,
            }
        };
        if let Some(rows) = hit {
            return Ok(rows);
        }
        let l = ListRef {
            address,
            list,
            token,
        };
        let (mut rows, _) = self
            .walk(l, Dir::Desc, hi, (lo > 0).then_some(lo), MAX_WALK_ROWS)
            .await?;
        rows.reverse();
        let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
        memo.retain(|w| w.key != key);
        memo.push(Walk {
            key,
            rows: rows.clone(),
            lo,
            hi,
            at: Instant::now(),
        });
        if memo.len() > WALK_MEMO_ENTRIES {
            memo.remove(0);
        }
        Ok(rows)
    }

    /// Oldest-first page: native (transactions + internal transactions, with fees) or one
    /// token's transfers, from the cursor's block.
    async fn history_page(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        let dir = Dir::Asc;
        let from = window::decode_cursor(&self.name, CURSOR_TAG, dir, cursor)?;
        let b = from.unwrap_or(0);
        let mut rows: Vec<Row>;
        let mut h = match token {
            None => {
                let (txs, reach) = self
                    .list_window(address, List::Txs, None, dir, from)
                    .await?;
                let hi = match reach {
                    Reach::End => None,
                    Reach::Through(Some(x)) => Some(x),
                    // Unreachable: a full page whose rows all lie past `from`, nothing yet.
                    Reach::Through(None) => Some(b.saturating_sub(1)),
                };
                rows = txs;
                if hi.is_none_or(|x| x >= b) {
                    rows.extend(
                        self.rows_between(address, List::Internal, None, b, hi)
                            .await?,
                    );
                }
                reach
            }
            Some(t) => {
                rows = self
                    .rows_between(address, List::Tokens, Some(t), b, None)
                    .await?;
                Reach::End
            }
        };
        rows.retain(|r| r.key() >= b && window::on_page(dir, r.key(), h));
        rows.sort_by_key(Row::order);
        // Keep the page small: end it after the block holding row `page_rows`.
        if rows.len() > self.page_rows {
            let cut = rows[self.page_rows - 1].key();
            rows.retain(|r| r.key() <= cut);
            h = window::horizon(dir, [h, Reach::Through(Some(cut))]);
        }
        let most = rows.iter().map(Row::key).max();
        if token.is_none() {
            let earliest = rows.iter().map(Row::key).min();
            self.check_early_internal(address, from, h, earliest)
                .await?;
        }
        let next =
            window::next_key(dir, from, most, h).map(|k| window::encode_cursor(CURSOR_TAG, dir, k));
        let mut page = self.build(address, &rows, token.is_none(), false).await?;
        page.next = next;
        Ok(page)
    }

    /// Newest-first page of every asset from the cursor's block.
    async fn recent_page(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        let dir = Dir::Desc;
        let from = window::decode_cursor(&self.name, CURSOR_TAG, dir, cursor)?;
        let mut rows = Vec::new();
        let mut reaches = Vec::new();
        for list in [List::Txs, List::Internal, List::Tokens] {
            let (r, reach) = self.list_window(address, list, None, dir, from).await?;
            rows.extend(r);
            reaches.push(reach);
        }
        let h = window::horizon(dir, reaches);
        rows.retain(|r| window::on_page(dir, r.key(), h));
        rows.sort_by_key(Row::order);
        let most = rows.iter().map(Row::key).min();
        let next =
            window::next_key(dir, from, most, h).map(|k| window::encode_cursor(CURSOR_TAG, dir, k));
        let mut page = self.build(address, &rows, false, true).await?;
        page.transfers.reverse();
        page.next = next;
        Ok(page)
    }

    /// Refuse a native page covering blocks below [`EARLY_GAPS_END`] whose internal
    /// transactions Blockscout has not fetched. Blocks before the address's first known
    /// movement are not checked when the page starts the history.
    async fn check_early_internal(
        &self,
        address: &Address,
        from: Option<u64>,
        h: Reach,
        earliest_row: Option<u64>,
    ) -> Result<()> {
        let lo = match from {
            Some(f) => f,
            None => match earliest_row {
                Some(e) => e,
                None => return Ok(()),
            },
        };
        let hi = match h {
            Reach::End => EARLY_GAPS_END - 1,
            Reach::Through(Some(x)) => x.min(EARLY_GAPS_END - 1),
            Reach::Through(None) => return Ok(()),
        };
        if lo > hi {
            return Ok(());
        }
        if self.internal_pending(address, lo, hi).await? {
            return Err(ProviderError::Unavailable {
                source_name: self.name.clone(),
                detail: format!(
                    "internal transactions of some blocks between {lo} and {hi} are not yet \
                     indexed, so the history of {address} would be incomplete"
                ),
            });
        }
        Ok(())
    }

    /// Whether Blockscout reports unfetched internal transactions in blocks `lo..=hi`
    /// (Etherscan-compatible API, status `"2"`; the REST API does not say).
    async fn internal_pending(&self, address: &Address, lo: u64, hi: u64) -> Result<bool> {
        let url = format!(
            "/api?module=account&action=txlistinternal&address={address}&startblock={lo}\
             &endblock={hi}&sort=asc&page=1&offset=1"
        );
        let env: Envelope = self.get(&url).await?;
        if env.is_rate_limited() {
            return Err(ProviderError::RateLimited(self.name.clone()));
        }
        match env.status.as_str() {
            "2" => Ok(true),
            "0" | "1" => Ok(false),
            other => Err(self.bad(format!("txlistinternal status {other:?}: {}", env.message))),
        }
    }

    /// Turn rows (in chain order) into transfers and fees, oldest first. `native` adds the
    /// fees the address paid; `resolve` looks up token transfers' transaction positions
    /// where the order within a block depends on them (recent activity).
    async fn build(
        &self,
        address: &Address,
        rows: &[Row],
        native: bool,
        resolve: bool,
    ) -> Result<HistoryPage> {
        let chain = Chain::Ethereum;
        let eth_asset = Asset::native(chain);
        let mut transfers = Vec::new();
        let mut fees = Vec::new();
        // Position and success of every transaction on the page that has them.
        let mut known: HashMap<String, (u32, bool)> = HashMap::new();
        for r in rows {
            match r {
                Row::Tx(t) => {
                    let ok = t.status.as_deref() == Some("ok");
                    known.insert(t.hash.to_ascii_lowercase(), (t.position.unwrap_or(0), ok));
                }
                Row::Internal(i) => {
                    known
                        .entry(i.transaction_hash.to_ascii_lowercase())
                        .or_insert((i.transaction_index, true));
                }
                Row::Token(_) => {}
            }
        }
        let mut hashes_by_block: HashMap<u64, HashSet<String>> = HashMap::new();
        for r in rows {
            hashes_by_block
                .entry(r.key())
                .or_default()
                .insert(r.hash().to_ascii_lowercase());
        }
        let mut looked_up: HashMap<String, u32> = HashMap::new();
        let mut skipped = 0usize;
        for r in rows {
            match r {
                Row::Tx(t) => {
                    let hash = normalize_tx_hash(chain, &t.hash)?;
                    let block = r.key();
                    let time = self.time(&t.timestamp, &hash)?;
                    let tx_index = t.position.unwrap_or(0);
                    let from = self.eth_address(&t.from.hash)?;
                    let success = t.status.as_deref() == Some("ok");
                    if native && &from == address {
                        let gas_used = t
                            .gas_used
                            .as_deref()
                            .map(parse_u128)
                            .transpose()
                            .map_err(|e| self.bad(e))?
                            .unwrap_or(0);
                        if gas_used < MIN_TX_GAS {
                            return Err(self.bad(format!(
                                "transaction {hash} reports gas used {gas_used} (every \
                                 transaction uses at least {MIN_TX_GAS}); its fee is unknown"
                            )));
                        }
                        let amount = match &t.fee {
                            Some(f) => parse_u128(&f.value).map_err(|e| self.bad(e))?,
                            None => return Err(self.bad(format!("{hash} has no fee"))),
                        };
                        if amount > 0 {
                            fees.push(FeePayment {
                                tx_hash: hash.clone(),
                                block_height: block,
                                tx_index,
                                time,
                                payer: from.clone(),
                                amount,
                            });
                        }
                    }
                    let value = parse_u128(&t.value).map_err(|e| self.bad(e))?;
                    if !success || value == 0 {
                        continue;
                    }
                    let to = match (&t.to, &t.created_contract) {
                        (Some(a), _) => self.eth_address(&a.hash)?,
                        (None, Some(c)) => self.eth_address(&c.hash)?,
                        (None, None) => continue,
                    };
                    transfers.push(Transfer {
                        tx_hash: hash,
                        index: 0,
                        block_height: block,
                        tx_index,
                        time,
                        from,
                        to,
                        asset: eth_asset.clone(),
                        amount: Amount::new(value, eth_asset.decimals),
                        kind: TransferKind::Native,
                    });
                }
                Row::Internal(i) => {
                    // Index 0 is the transaction's own call (its value is the native transfer).
                    if i.index == 0 || !i.success {
                        continue;
                    }
                    if is_not_a_transfer(i.kind.as_deref().unwrap_or(""))
                        || is_not_a_transfer(i.call_type.as_deref().unwrap_or(""))
                    {
                        continue;
                    }
                    let hash = normalize_tx_hash(chain, &i.transaction_hash)?;
                    // Defensive: nothing moves in a failed transaction.
                    if known.get(&hash).is_some_and(|(_, ok)| !ok) {
                        continue;
                    }
                    let value = parse_u128(&i.value).map_err(|e| self.bad(e))?;
                    if value == 0 {
                        continue;
                    }
                    let to = match (&i.to, &i.created_contract) {
                        (Some(a), _) => a,
                        (None, Some(c)) => c,
                        (None, None) => continue,
                    };
                    transfers.push(Transfer {
                        index: i.index,
                        block_height: r.key(),
                        tx_index: i.transaction_index,
                        time: self.time(&i.timestamp, &hash)?,
                        from: self.eth_address(&i.from.hash)?,
                        to: self.eth_address(&to.hash)?,
                        asset: eth_asset.clone(),
                        amount: Amount::new(value, eth_asset.decimals),
                        kind: TransferKind::Internal,
                        tx_hash: hash,
                    });
                }
                Row::Token(t) => {
                    let hash = normalize_tx_hash(chain, &t.transaction_hash)?;
                    let Some(asset) = token_asset_v2(&t.token, t.total.as_ref()) else {
                        skipped += 1;
                        continue;
                    };
                    let raw = t
                        .total
                        .as_ref()
                        .and_then(|x| x.value.clone())
                        .unwrap_or_default();
                    let amount = match Amount::from_raw_str(&raw, asset.decimals) {
                        Ok(a) if a.raw > 0 => a,
                        // Moves nothing (zero-value transfers are a common address-poisoning
                        // trick).
                        Ok(_) => continue,
                        Err(_) => {
                            skipped += 1;
                            continue;
                        }
                    };
                    let block = r.key();
                    let tx_index = if !resolve {
                        0
                    } else if let Some((i, _)) = known.get(&hash) {
                        *i
                    } else if hashes_by_block.get(&block).is_some_and(|s| s.len() > 1) {
                        match looked_up.get(&hash) {
                            Some(i) => *i,
                            None => {
                                let i = self.tx_position(&hash).await?;
                                looked_up.insert(hash.clone(), i);
                                i
                            }
                        }
                    } else {
                        0
                    };
                    transfers.push(Transfer {
                        index: t.log_index,
                        block_height: block,
                        tx_index,
                        time: self.time(&t.timestamp, &hash)?,
                        from: self.eth_address(&t.from.hash)?,
                        to: self.eth_address(&t.to.hash)?,
                        asset,
                        amount,
                        kind: TransferKind::Token,
                        tx_hash: hash,
                    });
                }
            }
        }
        if skipped > 0 {
            tracing::warn!(
                address = %address,
                skipped,
                "token transfers without decimals or with amounts beyond 128 bits (likely spam) skipped"
            );
        }
        // Chain order; within a transaction native, then internal, then token transfers.
        transfers.sort_by(|a, b| {
            (
                a.block_height,
                a.tx_index,
                &a.tx_hash,
                kind_rank(a.kind),
                a.index,
            )
                .cmp(&(
                    b.block_height,
                    b.tx_index,
                    &b.tx_hash,
                    kind_rank(b.kind),
                    b.index,
                ))
        });
        fees.sort_by_key(|f| f.position());
        Ok(HistoryPage {
            transfers,
            fees,
            next: None,
        })
    }

    fn time(&self, ts: &Option<String>, hash: &str) -> Result<u64> {
        ts.as_deref()
            .and_then(parse_utc)
            .ok_or_else(|| self.bad(format!("{hash}: missing or bad timestamp")))
    }

    fn eth_address(&self, s: &str) -> Result<Address> {
        Address::parse(Chain::Ethereum, s).map_err(|e| self.bad(format!("address {s:?}: {e}")))
    }

    /// A transaction's position in its block.
    async fn tx_position(&self, hash: &str) -> Result<u32> {
        let t: V2Tx = self.get(&format!("/api/v2/transactions/{hash}")).await?;
        t.position
            .ok_or_else(|| self.bad(format!("{hash} has no position in a block")))
    }

    async fn paged<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut items = Vec::new();
        let mut params: Option<String> = None;
        for _ in 0..MAX_TX_PAGES {
            let url = match &params {
                None => path.to_string(),
                Some(p) => format!("{path}?{p}"),
            };
            let page: V2Page<T> = self.get(&url).await?;
            items.extend(page.items);
            match page.next_page_params {
                Some(serde_json::Value::Object(p)) => params = Some(query_string(&p)),
                _ => return Ok(items),
            }
        }
        Err(self.bad(format!("{path}: more than {MAX_TX_PAGES} pages")))
    }
}

/// One list of one address (and token).
#[derive(Clone, Copy)]
struct ListRef<'a> {
    address: &'a Address,
    list: List,
    token: Option<&'a Address>,
}

/// An address list of the REST API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum List {
    Txs,
    Internal,
    Tokens,
}

impl List {
    fn path(self) -> &'static str {
        match self {
            List::Txs => "transactions",
            List::Internal => "internal-transactions",
            List::Tokens => "token-transfers",
        }
    }
}

/// Where a list page starts.
enum Start {
    /// The oldest (ascending) or newest (descending) row.
    Edge,
    /// Block `b` (inclusive), in the listing's order.
    Block(u64),
    /// The server's `next_page_params`, as a query string.
    Params(String),
}

#[derive(Debug, Clone)]
enum Row {
    Tx(V2Tx),
    Internal(V2AddrInternal),
    Token(V2AddrToken),
}

impl Row {
    fn key(&self) -> u64 {
        match self {
            Row::Tx(t) => t.block_number.unwrap_or(0),
            Row::Internal(i) => i.block_number,
            Row::Token(t) => t.block_number,
        }
    }

    fn hash(&self) -> &str {
        match self {
            Row::Tx(t) => &t.hash,
            Row::Internal(i) => &i.transaction_hash,
            Row::Token(t) => &t.transaction_hash,
        }
    }

    /// Chain order of rows of one list (and roughly across lists; `build` sorts exactly).
    fn order(&self) -> (u64, u32, u32) {
        match self {
            Row::Tx(t) => (self.key(), t.position.unwrap_or(0), 0),
            Row::Internal(i) => (i.block_number, i.transaction_index, i.index),
            Row::Token(t) => (t.block_number, 0, t.log_index),
        }
    }
}

fn token_asset_v2(token: &V2TokenInfo, total: Option<&V2Total>) -> Option<Asset> {
    if token.kind.as_deref() != Some("ERC-20") {
        return None;
    }
    let decimals = total
        .and_then(|t| t.decimals.clone())
        .or(token.decimals.clone())
        .unwrap_or_default();
    token_asset(
        &token.address_hash,
        token.symbol.as_deref().unwrap_or(""),
        &decimals,
    )
}

#[derive(Debug, Deserialize)]
struct Envelope {
    /// Missing when rate limited (`{"message":"Too many requests","result":null}`).
    #[serde(default)]
    status: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    result: serde_json::Value,
}

impl Envelope {
    /// Blockscout answers rate-limited Etherscan-compatible requests with a message instead
    /// of rows (HTTP 200 or 429); such an answer is never an empty page.
    fn is_rate_limited(&self) -> bool {
        let text = |s: &str| {
            let s = s.to_ascii_lowercase();
            s.contains("too many requests") || s.contains("rate limit")
        };
        text(&self.message) || self.result.as_str().is_some_and(text)
    }
}

fn kind_rank(k: TransferKind) -> u8 {
    match k {
        TransferKind::Native => 0,
        TransferKind::Internal => 1,
        TransferKind::Token => 2,
    }
}

/// Call types that move no value between two addresses (a delegate or static call runs code
/// in the caller's context; callcode sends value to the caller itself).
fn is_not_a_transfer(call_type: &str) -> bool {
    matches!(
        call_type.to_ascii_lowercase().as_str(),
        "delegatecall" | "staticcall" | "callcode"
    )
}

fn token_asset(contract: &str, symbol: &str, decimals: &str) -> Option<Asset> {
    let contract = Address::parse(Chain::Ethereum, contract).ok()?;
    let decimals: u8 = decimals.trim().parse().ok()?;
    let symbol = if symbol.trim().is_empty() {
        "?"
    } else {
        symbol.trim()
    };
    Some(Asset::token(Chain::Ethereum, contract, symbol, decimals))
}

fn parse_u128(s: &str) -> std::result::Result<u128, String> {
    s.trim()
        .parse()
        .map_err(|_| format!("not an amount: {s:?}"))
}

fn query_string(p: &serde_json::Map<String, serde_json::Value>) -> String {
    p.iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| {
            let v = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            format!("{k}={}", url_encode(&v))
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Unix seconds of an RFC 3339 UTC timestamp as Blockscout writes it
/// (`2024-09-20T19:55:23.000000Z`).
pub(crate) fn parse_utc(s: &str) -> Option<u64> {
    let s = s.trim();
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, u32, u32) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let time = time
        .strip_suffix('Z')
        .or_else(|| time.strip_suffix("+00:00"))?;
    let time = time.split('.').next()?;
    let mut t = time.split(':');
    let (hh, mm, ss): (u64, u64, u64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days)
        .ok()?
        .checked_mul(86_400)?
        .checked_add(hh * 3600 + mm * 60 + ss)
}

// ---- REST API v2 JSON shapes --------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct V2Page<T> {
    items: Vec<T>,
    #[serde(default)]
    next_page_params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2AddressRef {
    hash: String,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Fee {
    value: String,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Tx {
    hash: String,
    block_number: Option<u64>,
    #[serde(default)]
    block_hash: Option<String>,
    timestamp: Option<String>,
    position: Option<u32>,
    from: V2AddressRef,
    to: Option<V2AddressRef>,
    #[serde(default)]
    created_contract: Option<V2AddressRef>,
    value: String,
    fee: Option<V2Fee>,
    status: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    gas_used: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2TokenInfo {
    #[serde(alias = "address")]
    address_hash: String,
    symbol: Option<String>,
    decimals: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// `/api/v2/addresses/{a}/token-balances` row.
#[derive(Debug, Deserialize)]
struct V2TokenBalance {
    token: V2TokenInfo,
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Total {
    value: Option<String>,
    decimals: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2TokenTransfer {
    from: V2AddressRef,
    to: V2AddressRef,
    token: V2TokenInfo,
    total: Option<V2Total>,
    log_index: u32,
    #[serde(default)]
    block_hash: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Internal {
    index: u32,
    from: V2AddressRef,
    to: Option<V2AddressRef>,
    #[serde(default)]
    created_contract: Option<V2AddressRef>,
    value: String,
    success: bool,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    call_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Block {
    hash: String,
}

#[derive(Debug, Clone, Deserialize)]
struct V2Address {
    #[serde(default)]
    is_contract: bool,
    #[serde(default)]
    is_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    proxy_type: Option<String>,
    #[serde(default)]
    coin_balance: Option<String>,
}

/// Counts as strings (`/counters`) or numbers (`/tabs-counters`).
#[derive(Debug, Clone, Deserialize)]
struct V2Counters {
    #[serde(default, deserialize_with = "count")]
    transactions_count: u64,
    #[serde(default, deserialize_with = "count")]
    token_transfers_count: u64,
}

fn count<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

/// A row of an address's internal-transactions list.
#[derive(Debug, Clone, Deserialize)]
struct V2AddrInternal {
    block_number: u64,
    transaction_index: u32,
    index: u32,
    transaction_hash: String,
    from: V2AddressRef,
    to: Option<V2AddressRef>,
    #[serde(default)]
    created_contract: Option<V2AddressRef>,
    value: String,
    success: bool,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    call_type: Option<String>,
    #[serde(default)]
    timestamp: Option<String>,
}

/// A row of an address's token-transfers list.
#[derive(Debug, Clone, Deserialize)]
struct V2AddrToken {
    block_number: u64,
    log_index: u32,
    transaction_hash: String,
    from: V2AddressRef,
    to: V2AddressRef,
    token: V2TokenInfo,
    total: Option<V2Total>,
    #[serde(default)]
    timestamp: Option<String>,
}

impl Blockscout {
    fn build_tx(
        &self,
        t: V2Tx,
        block_hash: Option<String>,
        tokens: Vec<V2TokenTransfer>,
        internals: Vec<V2Internal>,
    ) -> Result<AccountTx> {
        let chain = Chain::Ethereum;
        let hash = normalize_tx_hash(chain, &t.hash)?;
        let from = self.eth_address(&t.from.hash)?;
        let to =
            t.to.as_ref()
                .map(|a| self.eth_address(&a.hash))
                .transpose()?;
        let mined = t.block_number.is_some();
        let block = match (t.block_number, block_hash) {
            (Some(height), Some(bh)) => Some(BlockRef {
                height,
                hash: bh.to_ascii_lowercase(),
                time: t
                    .timestamp
                    .as_deref()
                    .and_then(parse_utc)
                    .ok_or_else(|| self.bad(format!("{hash}: bad timestamp")))?,
            }),
            (Some(_), None) => return Err(self.bad(format!("{hash}: block without a hash"))),
            _ => None,
        };
        let success = mined && t.status.as_deref() == Some("ok");
        let fee = match &t.fee {
            Some(f) if mined => parse_u128(&f.value).map_err(|e| self.bad(e))?,
            _ => 0,
        };
        if mined {
            let gas_used = t
                .gas_used
                .as_deref()
                .map(parse_u128)
                .transpose()
                .map_err(|e| self.bad(e))?
                .unwrap_or(0);
            if gas_used < MIN_TX_GAS {
                return Err(self.bad(format!(
                    "transaction {hash} reports gas used {gas_used} (every transaction uses at \
                     least {MIN_TX_GAS}); its fee is unknown"
                )));
            }
        }
        let (height, tx_index, time) = match &block {
            Some(b) => (b.height, t.position.unwrap_or(0), b.time),
            None => (0, 0, 0),
        };
        let native = Asset::native(chain);
        let mut transfers = Vec::new();
        if success {
            let value = parse_u128(&t.value).map_err(|e| self.bad(e))?;
            let recipient = match (&to, &t.created_contract) {
                (Some(a), _) => Some(a.clone()),
                (None, Some(c)) => Some(self.eth_address(&c.hash)?),
                (None, None) => None,
            };
            if let (true, Some(recipient)) = (value > 0, recipient) {
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: 0,
                    block_height: height,
                    tx_index,
                    time,
                    from: from.clone(),
                    to: recipient,
                    asset: native.clone(),
                    amount: Amount::new(value, native.decimals),
                    kind: TransferKind::Native,
                });
            }
            for i in internals {
                // Index 0 is the transaction's own call, reported above.
                if i.index == 0 || !i.success {
                    continue;
                }
                if is_not_a_transfer(i.call_type.as_deref().unwrap_or(""))
                    || is_not_a_transfer(i.kind.as_deref().unwrap_or(""))
                {
                    continue;
                }
                let value = parse_u128(&i.value).map_err(|e| self.bad(e))?;
                if value == 0 {
                    continue;
                }
                let recipient = match (&i.to, &i.created_contract) {
                    (Some(a), _) => a,
                    (None, Some(c)) => c,
                    (None, None) => continue,
                };
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: i.index,
                    block_height: height,
                    tx_index,
                    time,
                    from: self.eth_address(&i.from.hash)?,
                    to: self.eth_address(&recipient.hash)?,
                    asset: native.clone(),
                    amount: Amount::new(value, native.decimals),
                    kind: TransferKind::Internal,
                });
            }
            let mut skipped = 0usize;
            for tt in tokens {
                if tt.token.kind.as_deref() != Some("ERC-20") {
                    continue;
                }
                let total = tt.total.as_ref();
                let decimals = total
                    .and_then(|t| t.decimals.clone())
                    .or(tt.token.decimals.clone())
                    .unwrap_or_default();
                let Some(asset) = token_asset(
                    &tt.token.address_hash,
                    tt.token.symbol.as_deref().unwrap_or(""),
                    &decimals,
                ) else {
                    skipped += 1;
                    continue;
                };
                let raw = total.and_then(|t| t.value.clone()).unwrap_or_default();
                let amount = match Amount::from_raw_str(&raw, asset.decimals) {
                    Ok(a) if a.raw > 0 => a,
                    Ok(_) => continue,
                    Err(_) => {
                        skipped += 1;
                        continue;
                    }
                };
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: tt.log_index,
                    block_height: height,
                    tx_index,
                    time,
                    from: self.eth_address(&tt.from.hash)?,
                    to: self.eth_address(&tt.to.hash)?,
                    asset,
                    amount,
                    kind: TransferKind::Token,
                });
            }
            if skipped > 0 {
                tracing::warn!(
                    tx = %hash,
                    skipped,
                    "token transfers without decimals or with amounts beyond 128 bits (likely spam) skipped"
                );
            }
        }
        transfers.sort_by_key(|t| (kind_rank(t.kind), t.index));
        Ok(AccountTx {
            chain,
            hash,
            block,
            tx_index,
            from,
            to,
            success,
            fee,
            method: t.method.filter(|m| !m.trim().is_empty()),
            transfers,
        })
    }
}

#[async_trait]
impl AccountProvider for Blockscout {
    fn name(&self) -> &str {
        &self.name
    }

    fn chain(&self) -> Chain {
        Chain::Ethereum
    }

    async fn tip_height(&self) -> Result<u64> {
        #[derive(Deserialize)]
        struct Block {
            height: u64,
        }
        let blocks: Vec<Block> = self.get("/api/v2/main-page/blocks").await?;
        blocks
            .iter()
            .map(|b| b.height)
            .max()
            .ok_or_else(|| self.bad("no latest block"))
    }

    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        require_chain(Chain::Ethereum, address)?;
        let empty = AccountSummary {
            address: address.clone(),
            is_contract: false,
            contract_name: None,
            tx_count: 0,
            token_transfer_count: 0,
            balance: 0,
            first_seen: None,
            last_seen: None,
        };
        let a: V2Address = match self.get(&format!("/api/v2/addresses/{address}")).await {
            Ok(a) => a,
            // Blockscout has never seen the address: no activity at all.
            Err(ProviderError::NotFound(_)) => return Ok(empty),
            Err(e) => return Err(e),
        };
        // Neither count is reliable alone: `/counters` is 0 until Blockscout computes it and
        // can be far too low (29 transactions for the Uniswap V2 router in Nov 2026);
        // `/tabs-counters` is exact up to 50 and says 51 for "more". The larger is a lower
        // bound of the real count.
        let counters: V2Counters = self
            .get(&format!("/api/v2/addresses/{address}/counters"))
            .await?;
        let tabs: V2Counters = self
            .get(&format!("/api/v2/addresses/{address}/tabs-counters"))
            .await?;
        // An EIP-7702 delegation makes an ordinary account look like a contract; it still
        // has a private key and is followed like any account.
        let delegated = a.proxy_type.as_deref() == Some("eip7702");
        let is_contract = a.is_contract && !delegated;
        let balance = match a.coin_balance.as_deref() {
            Some(b) => parse_u128(b).map_err(|e| self.bad(e))?,
            None => 0,
        };
        Ok(AccountSummary {
            is_contract,
            contract_name: if is_contract && a.is_verified == Some(true) {
                a.name.filter(|n| !n.trim().is_empty())
            } else {
                None
            },
            tx_count: counters.transactions_count.max(tabs.transactions_count),
            token_transfer_count: counters
                .token_transfers_count
                .max(tabs.token_transfers_count),
            balance,
            ..empty
        })
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        require_chain(Chain::Ethereum, address)?;
        if let Some(t) = token {
            require_chain(Chain::Ethereum, t)?;
        }
        self.history_page(address, token, cursor).await
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        let hash = normalize_tx_hash(Chain::Ethereum, hash)?;
        let t: V2Tx = self.get(&format!("/api/v2/transactions/{hash}")).await?;
        let (tokens, internals) = if t.block_number.is_some() {
            let tokens: Vec<V2TokenTransfer> = self
                .paged(&format!("/api/v2/transactions/{hash}/token-transfers"))
                .await?;
            let internals: Vec<V2Internal> = self
                .paged(&format!(
                    "/api/v2/transactions/{hash}/internal-transactions"
                ))
                .await?;
            (tokens, internals)
        } else {
            (Vec::new(), Vec::new())
        };
        let block_hash = match (&t.block_number, &t.block_hash) {
            (None, _) => None,
            (Some(_), Some(h)) => Some(h.clone()),
            (Some(n), None) => match tokens.iter().find_map(|t| t.block_hash.clone()) {
                Some(h) => Some(h),
                None => {
                    let b: V2Block = self.get(&format!("/api/v2/blocks/{n}")).await?;
                    Some(b.hash)
                }
            },
        };
        self.build_tx(t, block_hash, tokens, internals)
    }

    /// ERC-20 balances (NFTs left out); tokens without decimals or with amounts beyond 128
    /// bits (spam) are skipped.
    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        require_chain(Chain::Ethereum, address)?;
        let rows: Vec<V2TokenBalance> = match self
            .get(&format!("/api/v2/addresses/{address}/token-balances"))
            .await
        {
            Ok(r) => r,
            Err(ProviderError::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for r in rows {
            let Some(asset) = token_asset_v2(&r.token, None) else {
                continue;
            };
            match Amount::from_raw_str(r.value.as_deref().unwrap_or("0"), asset.decimals) {
                Ok(a) if a.raw > 0 => out.push(TokenBalance {
                    asset,
                    amount: a.raw,
                }),
                _ => {}
            }
        }
        Ok(out)
    }

    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        require_chain(Chain::Ethereum, address)?;
        self.recent_page(address, cursor).await
    }
}

#[cfg(test)]
mod tests;
