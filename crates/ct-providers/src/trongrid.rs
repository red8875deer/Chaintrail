//! Tron from TronGrid (api.trongrid.io, or a self-hosted java-tron node with its event and
//! transaction indexes).
//!
//! - History: `/v1/accounts/{a}/transactions` (every transaction the address takes part in,
//!   including as the target of a contract's internal call, with fees and internal
//!   transactions) and `/v1/accounts/{a}/transactions/trc20` (TRC-20 `Transfer` and
//!   `Approval` events), both sorted by block timestamp, filtered by timestamp range and
//!   paged with `meta.fingerprint`. Only solidified (irreversible) data is asked for.
//! - Transactions: `/wallet/gettransactionbyid` and `/wallet/gettransactioninfobyid` (fee,
//!   result, internal transactions, event logs).
//!
//! Keys are block timestamps in whole seconds (one block every 3 s, each with its own
//! timestamp; TronGrid compares `min_timestamp`/`max_timestamp` by the second), so pages end
//! at block boundaries as for Ethereum (`crate::window`); cursors are
//! `"tg1:a|d:<unix seconds>"`.
//!
//! What TronGrid does not say, and how it is handled:
//! - A transaction's position in its block: `tx_index` is 0, and movements of different
//!   transactions in one block are ordered by transaction hash (the real order is not known;
//!   TronGrid itself lists them in varying order).
//! - TRC-20 list rows have no block number and no event index: heights come from the
//!   address's transaction list for the same time range (one request) or, failing that,
//!   `gettransactioninfobyid`; a TRC-20 transfer's `index` in history is its position among
//!   the address's transfers of that transaction in TronGrid's order. `tx()` reports event
//!   indexes from the logs.
//! - TRC-10 assets (`TransferAssetContract`, `call_token_value`) are ignored: only TRX and
//!   TRC-20 are traced. Approval events are not transfers and are skipped.
//! - Staking (freeze/unfreeze/withdraw), voting rewards and other balance changes that are
//!   not transfers between addresses are not in the history (the rebuilt TRX balance then
//!   differs from the current one).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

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

/// Block-height lookups (`gettransactioninfobyid`) for TRC-20 rows run this many at a time.
const HEIGHT_LOOKUPS_IN_FLIGHT: usize = 2;
/// With a Tronscan height source: rows still without a height after the transaction list
/// that are looked up one by one; more are asked from Tronscan's transfer list first.
pub const TRONSCAN_HEIGHTS_MIN: usize = 3;
/// Rows per request of Tronscan's transfer list (its maximum).
const TRONSCAN_ROWS: usize = 50;
/// Most Tronscan requests for the heights of one history page.
const TRONSCAN_MAX_PAGES: usize = 8;

/// Rows asked per list request (TronGrid's maximum).
pub const LIST_LIMIT: usize = 200;
/// Most movements on one history page (whole blocks are kept together).
pub const HISTORY_PAGE_ROWS: usize = 200;
/// Rows asked per list for one page of recent activity.
pub const RECENT_LIST_LIMIT: usize = 50;
/// Most rows of one list read for one address in one block.
pub const MAX_ROWS_PER_BLOCK: usize = 5_000;
/// Cursor tag: cursors from other sources are refused as unsupported.
const CURSOR_TAG: &str = "tg1";
/// keccak256("Transfer(address,address,uint256)").
const TRANSFER_TOPIC: &str = "ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

pub struct TronGrid {
    name: String,
    /// API root without trailing slash, e.g. `https://api.trongrid.io`.
    base: String,
    http: Arc<dyn Transport>,
    limit: usize,
    page_rows: usize,
    /// Tronscan (name, API root) for TRC-20 rows' block heights, 50 a request.
    heights_from: Option<(String, String)>,
}

impl TronGrid {
    pub fn new(name: impl Into<String>, base: impl Into<String>, http: HttpClient) -> Self {
        Self::with_transport(name, base, Arc::new(http))
    }

    /// The public mainnet API, api.trongrid.io (no key).
    pub fn mainnet(http: HttpClient) -> Self {
        Self::new("api.trongrid.io", "https://api.trongrid.io", http)
    }

    pub fn with_transport(
        name: impl Into<String>,
        base: impl Into<String>,
        http: Arc<dyn Transport>,
    ) -> Self {
        TronGrid {
            name: name.into(),
            base: base.into().trim_end_matches('/').to_string(),
            http,
            limit: LIST_LIMIT,
            page_rows: HISTORY_PAGE_ROWS,
            heights_from: None,
        }
    }

    /// Takes TRC-20 rows' block heights from Tronscan's transfer list (`name`, API root
    /// `base`, e.g. apilist.tronscanapi.com) when a page has several rows without one: 50
    /// rows a request instead of one transaction lookup each. A height is used only where
    /// Tronscan lists the same transaction at the same block time; the rest are looked up.
    pub fn with_tronscan_heights(
        mut self,
        name: impl Into<String>,
        base: impl Into<String>,
    ) -> Self {
        self.heights_from = Some((name.into(), base.into().trim_end_matches('/').to_string()));
        self
    }

    /// Rows asked per list request (1-200) and most movements on a history page.
    pub fn with_page_rows(mut self, rows: usize) -> Self {
        self.page_rows = rows.max(1);
        self.limit = rows.clamp(1, LIST_LIMIT);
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

    fn tron(&self, hex_or_base58: &str) -> Result<Address> {
        let s = hex_or_base58.trim();
        let parsed = if s.starts_with('T') {
            Address::parse(Chain::Tron, s)
        } else {
            Address::tron_from_hex(s)
        };
        parsed.map_err(|e| self.bad(format!("address {s:?}: {e}")))
    }

    // ---- lists -----------------------------------------------------------------------

    /// One request to a list. `range` is (min_timestamp, max_timestamp), inclusive.
    async fn list_page<R: DeserializeOwned + Keyed>(
        &self,
        q: &ListQuery<'_>,
        range: (Option<u64>, Option<u64>),
        limit: usize,
        fingerprint: Option<&str>,
    ) -> Result<(Vec<R>, Option<String>)> {
        let order = match q.dir {
            Dir::Asc => "asc",
            Dir::Desc => "desc",
        };
        let mut url = format!(
            "/v1/accounts/{}/{}?only_confirmed=true&order_by=block_timestamp,{order}&limit={limit}",
            q.address,
            q.list.path()
        );
        if let Some(c) = q.token {
            url.push_str(&format!("&contract_address={c}"));
        }
        // Keys are seconds; TronGrid takes milliseconds.
        if let Some(t) = range.0 {
            url.push_str(&format!("&min_timestamp={}", t * 1000));
        }
        if let Some(t) = range.1 {
            url.push_str(&format!("&max_timestamp={}", t * 1000 + 999));
        }
        if let Some(f) = fingerprint {
            url.push_str(&format!("&fingerprint={f}"));
        }
        let page: V1Page = self.get(&url).await?;
        if !page.success {
            return Err(self.bad(format!(
                "{url}: {}",
                page.error.unwrap_or_else(|| "success: false".into())
            )));
        }
        let mut rows = page
            .data
            .into_iter()
            .map(serde_json::from_value)
            .collect::<std::result::Result<Vec<R>, _>>()
            .map_err(|e| self.bad(format!("{url}: {e}")))?;
        // Never trust the range filter alone.
        rows.retain(|r: &R| {
            range.0.is_none_or(|lo| r.key() >= lo) && range.1.is_none_or(|hi| r.key() <= hi)
        });
        let next = page
            .meta
            .and_then(|m| m.fingerprint)
            .filter(|f| !f.is_empty());
        Ok((rows, next))
    }

    /// One page of a list from timestamp `from` in `q.dir`, made complete for its last
    /// block when every row is in block `from`.
    async fn window<R: DeserializeOwned + Keyed>(
        &self,
        q: &ListQuery<'_>,
        from: Option<u64>,
        limit: usize,
    ) -> Result<(Vec<R>, Reach)> {
        let range = match q.dir {
            Dir::Asc => (from, None),
            Dir::Desc => (None, from),
        };
        let (mut rows, next) = self.list_page::<R>(q, range, limit, None).await?;
        let Some(_) = next else {
            return Ok((rows, Reach::End));
        };
        if rows.len() < limit {
            // A fingerprint with a short page: nothing more follows.
            return Ok((rows, Reach::End));
        }
        let last = rows.last().map(Keyed::key);
        match (last, from) {
            (Some(k), Some(f)) if k == f => {
                rows = self.whole_block(q, f).await?;
                Ok((rows, window::complete_through(q.dir, Some(k), Some(f))))
            }
            (Some(k), _) => Ok((rows, window::complete_through(q.dir, Some(k), None))),
            (None, _) => Ok((rows, Reach::End)),
        }
    }

    /// Every row of block `ts` (timestamp) in a list.
    async fn whole_block<R: DeserializeOwned + Keyed>(
        &self,
        q: &ListQuery<'_>,
        ts: u64,
    ) -> Result<Vec<R>> {
        let mut rows = Vec::new();
        let mut fingerprint: Option<String> = None;
        loop {
            let (part, next) = self
                .list_page::<R>(q, (Some(ts), Some(ts)), LIST_LIMIT, fingerprint.as_deref())
                .await?;
            let n = part.len();
            rows.extend(part);
            if rows.len() > MAX_ROWS_PER_BLOCK {
                return Err(self.bad(format!(
                    "more than {MAX_ROWS_PER_BLOCK} {} rows for {} in the block at {ts}",
                    q.list.path(),
                    q.address
                )));
            }
            match next {
                Some(f) if n == LIST_LIMIT => fingerprint = Some(f),
                _ => return Ok(rows),
            }
        }
    }

    /// Block heights for TRC-20 rows (keyed by block timestamp), from the address's
    /// transaction list over the same time range, then transaction info for the rest.
    async fn heights(
        &self,
        address: &Address,
        token: Option<&Address>,
        rows: &[Trc20Row],
        mut known: HashMap<u64, u64>,
    ) -> Result<HashMap<u64, u64>> {
        let missing: BTreeMap<u64, &str> = rows
            .iter()
            .filter(|r| !known.contains_key(&r.block_timestamp))
            .map(|r| (r.block_timestamp, r.transaction_id.as_str()))
            .collect();
        let (Some(lo), Some(hi)) = (
            missing.keys().next().copied(),
            missing.keys().next_back().copied(),
        ) else {
            return Ok(known);
        };
        let q = ListQuery {
            address,
            list: List::Txs,
            token: None,
            dir: Dir::Asc,
        };
        let (txs, _) = self
            .list_page::<TxRow>(&q, (Some(lo / 1000), Some(hi / 1000)), self.limit, None)
            .await?;
        for t in &txs {
            known.insert(t.block_timestamp, t.block_number);
        }
        let left: Vec<&Trc20Row> = rows
            .iter()
            .filter(|r| !known.contains_key(&r.block_timestamp))
            .collect();
        let blocks_left = missing.keys().filter(|ts| !known.contains_key(ts)).count();
        if blocks_left >= TRONSCAN_HEIGHTS_MIN
            && let Some((name, base)) = &self.heights_from
        {
            match self
                .tronscan_heights(name, base, address, token, &left)
                .await
            {
                Ok(found) => known.extend(found),
                // The rest are looked up one by one.
                Err(e) => tracing::warn!(address = %address, error = %e, "Tronscan heights failed"),
            }
        }
        // One lookup per remaining block, a few at a time: each takes a round trip, and the
        // client's per-host spacing keeps the rate within TronGrid's limit.
        use futures_util::stream::{self, StreamExt, TryStreamExt};
        let lookups: Vec<_> = missing
            .into_iter()
            .filter(|(ts, _)| !known.contains_key(ts))
            .map(|(ts, txid)| self.height_of(ts, txid.to_string()))
            .collect();
        let found: Vec<(u64, u64)> = stream::iter(lookups)
            .buffer_unordered(HEIGHT_LOOKUPS_IN_FLIGHT)
            .try_collect()
            .await?;
        known.extend(found);
        Ok(known)
    }

    /// Heights (by block timestamp) of `rows` from Tronscan's TRC-20 transfer list for the
    /// same address, token and time range: only where Tronscan lists the same transaction
    /// at the same block time.
    async fn tronscan_heights(
        &self,
        name: &str,
        base: &str,
        address: &Address,
        token: Option<&Address>,
        rows: &[&Trc20Row],
    ) -> Result<HashMap<u64, u64>> {
        let want: HashMap<String, u64> = rows
            .iter()
            .map(|r| (r.transaction_id.to_ascii_lowercase(), r.block_timestamp))
            .collect();
        let (Some(lo), Some(hi)) = (
            rows.iter().map(|r| r.block_timestamp).min(),
            rows.iter().map(|r| r.block_timestamp).max(),
        ) else {
            return Ok(HashMap::new());
        };
        let blocks: HashSet<u64> = want.values().copied().collect();
        let mut found: HashMap<u64, u64> = HashMap::new();
        for page in 0..TRONSCAN_MAX_PAGES {
            let mut url = format!(
                "{base}/api/token_trc20/transfers?relatedAddress={address}&start_timestamp={lo}\
                 &end_timestamp={hi}&limit={TRONSCAN_ROWS}&start={}",
                page * TRONSCAN_ROWS
            );
            if let Some(t) = token {
                url.push_str(&format!("&contract_address={t}"));
            }
            let list: TronscanTransfers = get_json(self.http.as_ref(), name, &url).await?;
            let n = list.token_transfers.len();
            for r in list.token_transfers {
                if want.get(&r.transaction_id.to_ascii_lowercase()) == Some(&r.block_ts) {
                    found.insert(r.block_ts, r.block);
                }
            }
            if n < TRONSCAN_ROWS || blocks.iter().all(|b| found.contains_key(b)) {
                break;
            }
        }
        Ok(found)
    }

    /// `(timestamp, height)` of the block holding `txid`.
    async fn height_of(&self, ts: u64, txid: String) -> Result<(u64, u64)> {
        match self.info(&txid).await?.block_number {
            Some(n) => Ok((ts, n)),
            None => Err(self.bad(format!("{txid}: no block number"))),
        }
    }

    async fn info(&self, txid: &str) -> Result<TxInfo> {
        self.get(&format!("/wallet/gettransactioninfobyid?value={txid}"))
            .await
    }

    /// Oldest-first page: TRX (transactions, with internal transfers and fees) or one
    /// TRC-20 token.
    async fn history_page(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        let dir = Dir::Asc;
        let from = window::decode_cursor(&self.name, CURSOR_TAG, dir, cursor)?;
        let list = if token.is_some() {
            List::Trc20
        } else {
            List::Txs
        };
        let q = ListQuery {
            address,
            list,
            token,
            dir,
        };
        let mut page = match list {
            List::Txs => {
                let (mut rows, h) = self.window::<TxRow>(&q, from, self.limit).await?;
                rows.retain(|r| window::on_page(dir, r.key(), h));
                rows.sort_by_key(Keyed::key);
                let (rows, h) = cut(rows, h, self.page_rows);
                let most = rows.iter().map(Keyed::key).max();
                let mut page = self.build_native(address, &rows, true).await?;
                page.next = window::next_key(dir, from, most, h)
                    .map(|k| window::encode_cursor(CURSOR_TAG, dir, k));
                page
            }
            List::Trc20 => {
                let (mut rows, h) = self.window::<Trc20Row>(&q, from, self.limit).await?;
                rows.retain(|r| window::on_page(dir, r.key(), h));
                rows.sort_by_key(Keyed::key);
                let (rows, h) = cut(rows, h, self.page_rows);
                let most = rows.iter().map(Keyed::key).max();
                let heights = self.heights(address, token, &rows, HashMap::new()).await?;
                let mut page = HistoryPage {
                    transfers: self.build_trc20(address, &rows, &heights)?,
                    ..HistoryPage::default()
                };
                page.next = window::next_key(dir, from, most, h)
                    .map(|k| window::encode_cursor(CURSOR_TAG, dir, k));
                page
            }
        };
        sort_transfers(&mut page.transfers);
        page.fees
            .sort_by(|a, b| (a.block_height, &a.tx_hash).cmp(&(b.block_height, &b.tx_hash)));
        Ok(page)
    }

    /// Newest-first page of TRX and every TRC-20 token.
    async fn recent_page(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        let dir = Dir::Desc;
        let from = window::decode_cursor(&self.name, CURSOR_TAG, dir, cursor)?;
        let limit = RECENT_LIST_LIMIT.min(self.limit);
        let q = |list| ListQuery {
            address,
            list,
            token: None,
            dir,
        };
        let (mut txs, ht) = self.window::<TxRow>(&q(List::Txs), from, limit).await?;
        let (mut tokens, hk) = self
            .window::<Trc20Row>(&q(List::Trc20), from, limit)
            .await?;
        let h = window::horizon(dir, [ht, hk]);
        txs.retain(|r| window::on_page(dir, r.key(), h));
        tokens.retain(|r| window::on_page(dir, r.key(), h));
        let most = txs
            .iter()
            .map(Keyed::key)
            .chain(tokens.iter().map(Keyed::key))
            .min();
        let known: HashMap<u64, u64> = txs
            .iter()
            .map(|t| (t.block_timestamp, t.block_number))
            .collect();
        let heights = self.heights(address, None, &tokens, known).await?;
        let mut transfers = self.build_native(address, &txs, false).await?.transfers;
        transfers.extend(self.build_trc20(address, &tokens, &heights)?);
        sort_transfers(&mut transfers);
        transfers.reverse();
        Ok(HistoryPage {
            transfers,
            fees: Vec::new(),
            next: window::next_key(dir, from, most, h)
                .map(|k| window::encode_cursor(CURSOR_TAG, dir, k)),
        })
    }

    /// TRX movements (and fees) of the address in transaction rows.
    async fn build_native(
        &self,
        address: &Address,
        rows: &[TxRow],
        with_fees: bool,
    ) -> Result<HistoryPage> {
        let mut page = HistoryPage::default();
        let trx = Asset::native(Chain::Tron);
        let mut seen: HashSet<String> = HashSet::new();
        for r in rows {
            let hash = normalize_tx_hash(Chain::Tron, &r.tx_id)?;
            // One transaction can be listed twice when a block is read whole.
            if !seen.insert(hash.clone()) {
                continue;
            }
            let time = r.block_timestamp / 1000;
            let Some(c) = r.raw_data.contract.first() else {
                continue;
            };
            let v = &c.parameter.value;
            let owner = self.tron(&v.owner_address)?;
            let success = r.ret.first().map(|x| x.contract_ret.as_deref()) == Some(Some("SUCCESS"));
            if with_fees && &owner == address {
                let fee = r
                    .ret
                    .first()
                    .and_then(|x| x.fee)
                    .unwrap_or_else(|| r.net_fee.unwrap_or(0) + r.energy_fee.unwrap_or(0));
                if fee > 0 {
                    page.fees.push(FeePayment {
                        tx_hash: hash.clone(),
                        block_height: r.block_number,
                        tx_index: 0,
                        time,
                        payer: owner.clone(),
                        amount: u128::from(fee),
                    });
                }
            }
            if !success {
                continue;
            }
            let top = match c.kind.as_str() {
                "TransferContract" => match (&v.to_address, v.amount) {
                    (Some(to), Some(a)) if a > 0 => Some((self.tron(to)?, a)),
                    _ => None,
                },
                "TriggerSmartContract" => match (&v.contract_address, v.call_value) {
                    (Some(to), Some(a)) if a > 0 => Some((self.tron(to)?, a)),
                    _ => None,
                },
                "CreateSmartContract" => match v.new_contract.as_ref().and_then(|n| n.call_value) {
                    Some(a) if a > 0 => {
                        let info = self.info(&hash).await?;
                        let to = info.contract_address.ok_or_else(|| {
                            self.bad(format!("{hash}: contract creation without an address"))
                        })?;
                        Some((self.tron(&to)?, a))
                    }
                    _ => None,
                },
                // TRC-10 transfers, staking, votes, account changes: no TRX transfer.
                _ => None,
            };
            if let Some((to, amount)) = top.filter(|(to, _)| &owner == address || to == address) {
                page.transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: 0,
                    block_height: r.block_number,
                    tx_index: 0,
                    time,
                    from: owner.clone(),
                    to,
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(amount), trx.decimals),
                    kind: TransferKind::Native,
                });
            }
            for (k, it) in r.internal_transactions.iter().enumerate() {
                if it.data.rejected {
                    continue;
                }
                let Some(amount) = it
                    .data
                    .call_value
                    .as_ref()
                    .and_then(|m| m.get("_").copied())
                else {
                    continue;
                };
                if amount == 0 {
                    continue;
                }
                let (from, to) = (self.tron(&it.from_address)?, self.tron(&it.to_address)?);
                if &from != address && &to != address {
                    continue;
                }
                page.transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: k as u32 + 1,
                    block_height: r.block_number,
                    tx_index: 0,
                    time,
                    from,
                    to,
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(amount), trx.decimals),
                    kind: TransferKind::Internal,
                });
            }
        }
        Ok(page)
    }

    /// TRC-20 transfers in list rows (Approval events skipped).
    fn build_trc20(
        &self,
        address: &Address,
        rows: &[Trc20Row],
        heights: &HashMap<u64, u64>,
    ) -> Result<Vec<Transfer>> {
        let mut out = Vec::new();
        let mut ordinal: HashMap<String, u32> = HashMap::new();
        let mut skipped = 0usize;
        for r in rows {
            if r.kind != "Transfer" {
                continue;
            }
            let hash = normalize_tx_hash(Chain::Tron, &r.transaction_id)?;
            let index = {
                let n = ordinal.entry(hash.clone()).or_insert(0);
                *n += 1;
                *n - 1
            };
            let contract = self.tron(&r.token_info.address)?;
            let decimals = r.token_info.decimals;
            let amount = match Amount::from_raw_str(&r.value, decimals) {
                Ok(a) if a.raw > 0 => a,
                Ok(_) => continue,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let block_height = *heights
                .get(&r.block_timestamp)
                .ok_or_else(|| self.bad(format!("{hash}: block height unknown")))?;
            let symbol = r.token_info.symbol.trim();
            out.push(Transfer {
                tx_hash: hash,
                index,
                block_height,
                tx_index: 0,
                time: r.block_timestamp / 1000,
                from: self.tron(&r.from)?,
                to: self.tron(&r.to)?,
                asset: Asset::token(
                    Chain::Tron,
                    contract,
                    if symbol.is_empty() { "?" } else { symbol },
                    decimals,
                ),
                amount,
                kind: TransferKind::Token,
            });
        }
        if skipped > 0 {
            tracing::warn!(
                address = %address,
                skipped,
                "TRC-20 transfers with amounts beyond 128 bits (likely spam) skipped"
            );
        }
        Ok(out)
    }

    /// Decimals and symbols of TRC-20 contracts.
    async fn token_info(&self, contracts: &[Address]) -> Result<HashMap<Address, Asset>> {
        let mut out = HashMap::new();
        let mut ask = Vec::new();
        for c in contracts {
            match Asset::well_known(c) {
                Some(a) => {
                    out.insert(c.clone(), a);
                }
                None => ask.push(c.as_str().to_string()),
            }
        }
        ask.sort();
        ask.dedup();
        if ask.is_empty() {
            return Ok(out);
        }
        #[derive(Deserialize)]
        struct Info {
            contract_address: String,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            decimals: Option<serde_json::Value>,
        }
        #[derive(Deserialize)]
        struct Infos {
            #[serde(default)]
            data: Vec<Info>,
        }
        let infos: Infos = self
            .get(&format!("/v1/trc20/info?contract_list={}", ask.join(",")))
            .await?;
        for i in infos.data {
            let Ok(contract) = Address::parse(Chain::Tron, &i.contract_address) else {
                continue;
            };
            let decimals = match &i.decimals {
                Some(serde_json::Value::Number(n)) => n.as_u64(),
                Some(serde_json::Value::String(s)) => s.trim().parse().ok(),
                _ => None,
            };
            let Some(decimals) = decimals.and_then(|d| u8::try_from(d).ok()) else {
                continue;
            };
            let symbol = i.symbol.unwrap_or_default();
            let symbol = if symbol.trim().is_empty() {
                "?".to_string()
            } else {
                symbol.trim().to_string()
            };
            out.insert(
                contract.clone(),
                Asset::token(Chain::Tron, contract, &symbol, decimals),
            );
        }
        Ok(out)
    }

    async fn counts(&self, address: &Address, list: List) -> Result<u64> {
        let q = ListQuery {
            address,
            list,
            token: None,
            dir: Dir::Desc,
        };
        let (rows, _) = self
            .list_page::<serde_json::Value>(&q, (None, None), self.limit, None)
            .await?;
        Ok(rows.len() as u64)
    }
}

/// Keep at most `rows` movements, ending after the block of the last kept one.
fn cut<R: Keyed>(mut v: Vec<R>, h: Reach, rows: usize) -> (Vec<R>, Reach) {
    if v.len() <= rows {
        return (v, h);
    }
    let last = v[rows - 1].key();
    v.retain(|r| r.key() <= last);
    (
        v,
        window::horizon(Dir::Asc, [h, Reach::Through(Some(last))]),
    )
}

/// Chain order as far as Tron sources tell it: block, then transaction hash (the position
/// in the block is unknown), native before internal before token, then index.
fn sort_transfers(t: &mut [Transfer]) {
    let rank = |k: TransferKind| match k {
        TransferKind::Native => 0,
        TransferKind::Internal => 1,
        TransferKind::Token => 2,
    };
    t.sort_by(|a, b| {
        (a.block_height, &a.tx_hash, rank(a.kind), a.index).cmp(&(
            b.block_height,
            &b.tx_hash,
            rank(b.kind),
            b.index,
        ))
    });
}

/// u128 of a 32-byte big-endian hex word; `None` when it does not fit.
fn hex_u128(word: &str) -> Option<u128> {
    let w = word.trim().trim_start_matches("0x");
    let significant = w.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    if significant.len() > 32 {
        return None;
    }
    u128::from_str_radix(significant, 16).ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum List {
    Txs,
    Trc20,
}

impl List {
    fn path(self) -> &'static str {
        match self {
            List::Txs => "transactions",
            List::Trc20 => "transactions/trc20",
        }
    }
}

struct ListQuery<'a> {
    address: &'a Address,
    list: List,
    token: Option<&'a Address>,
    dir: Dir,
}

trait Keyed {
    fn key(&self) -> u64;
}

/// Keys: block timestamps in whole seconds.
impl Keyed for TxRow {
    fn key(&self) -> u64 {
        self.block_timestamp / 1000
    }
}

impl Keyed for Trc20Row {
    fn key(&self) -> u64 {
        self.block_timestamp / 1000
    }
}

impl Keyed for serde_json::Value {
    fn key(&self) -> u64 {
        self.get("block_timestamp")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            / 1000
    }
}

// ---- JSON shapes --------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct V1Page {
    #[serde(default)]
    data: Vec<serde_json::Value>,
    #[serde(default = "yes")]
    success: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    meta: Option<V1Meta>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct V1Meta {
    #[serde(default)]
    fingerprint: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Ret {
    #[serde(rename = "contractRet", default)]
    contract_ret: Option<String>,
    #[serde(default)]
    fee: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct NewContract {
    #[serde(default)]
    call_value: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct ContractValue {
    #[serde(default)]
    owner_address: String,
    #[serde(default)]
    to_address: Option<String>,
    #[serde(default)]
    amount: Option<u64>,
    #[serde(default)]
    contract_address: Option<String>,
    #[serde(default)]
    call_value: Option<u64>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    new_contract: Option<NewContract>,
}

#[derive(Debug, Clone, Deserialize)]
struct ContractParameter {
    value: ContractValue,
}

#[derive(Debug, Clone, Deserialize)]
struct Contract {
    #[serde(rename = "type")]
    kind: String,
    parameter: ContractParameter,
}

#[derive(Debug, Clone, Deserialize)]
struct RawData {
    #[serde(default)]
    contract: Vec<Contract>,
}

#[derive(Debug, Clone, Deserialize)]
struct InternalData {
    #[serde(default)]
    rejected: bool,
    /// Amounts by asset: `"_"` is TRX, other keys are TRC-10 token ids.
    #[serde(default)]
    call_value: Option<HashMap<String, u64>>,
}

#[derive(Debug, Clone, Deserialize)]
struct ListInternal {
    data: InternalData,
    from_address: String,
    to_address: String,
}

/// A transaction in `/v1/accounts/{a}/transactions`.
#[derive(Debug, Clone, Deserialize)]
struct TxRow {
    #[serde(rename = "txID")]
    tx_id: String,
    #[serde(rename = "blockNumber")]
    block_number: u64,
    block_timestamp: u64,
    #[serde(default)]
    ret: Vec<Ret>,
    #[serde(default)]
    net_fee: Option<u64>,
    #[serde(default)]
    energy_fee: Option<u64>,
    raw_data: RawData,
    #[serde(default)]
    internal_transactions: Vec<ListInternal>,
}

#[derive(Debug, Clone, Deserialize)]
struct TokenInfo {
    address: String,
    #[serde(default)]
    symbol: String,
    decimals: u8,
}

/// A row of `/v1/accounts/{a}/transactions/trc20`.
#[derive(Debug, Clone, Deserialize)]
struct Trc20Row {
    transaction_id: String,
    token_info: TokenInfo,
    block_timestamp: u64,
    from: String,
    to: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
}

/// Tronscan `/api/token_trc20/transfers` (only what the heights need).
#[derive(Debug, Deserialize)]
struct TronscanTransfers {
    #[serde(default)]
    token_transfers: Vec<TronscanTransfer>,
}

#[derive(Debug, Deserialize)]
struct TronscanTransfer {
    transaction_id: String,
    block_ts: u64,
    block: u64,
}

/// `/wallet/gettransactionbyid`: `{}` when unknown.
#[derive(Debug, Deserialize)]
struct WalletTx {
    #[serde(rename = "txID", default)]
    tx_id: Option<String>,
    #[serde(default)]
    ret: Vec<Ret>,
    raw_data: Option<RawData>,
}

#[derive(Debug, Deserialize)]
struct CallValueInfo {
    #[serde(rename = "callValue", default)]
    call_value: Option<u64>,
    #[serde(rename = "tokenId", default)]
    token_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct InfoInternal {
    caller_address: String,
    #[serde(rename = "transferTo_address")]
    transfer_to_address: String,
    #[serde(rename = "callValueInfo", default)]
    call_value_info: Vec<CallValueInfo>,
    #[serde(default)]
    rejected: bool,
}

#[derive(Debug, Deserialize)]
struct Log {
    address: String,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    data: String,
}

/// `/wallet/gettransactioninfobyid`: `{}` when unknown or not yet in a block.
#[derive(Debug, Deserialize)]
struct TxInfo {
    #[serde(rename = "blockNumber", default)]
    block_number: Option<u64>,
    #[serde(rename = "blockTimeStamp", default)]
    block_time_stamp: Option<u64>,
    #[serde(default)]
    fee: Option<u64>,
    #[serde(default)]
    contract_address: Option<String>,
    #[serde(default)]
    log: Vec<Log>,
    #[serde(default)]
    internal_transactions: Vec<InfoInternal>,
}

#[derive(Debug, Deserialize)]
struct BlockHeader {
    #[serde(rename = "blockID", default)]
    block_id: Option<String>,
    block_header: Option<BlockHeaderInner>,
}

#[derive(Debug, Deserialize)]
struct BlockHeaderInner {
    raw_data: BlockRaw,
}

#[derive(Debug, Deserialize)]
struct BlockRaw {
    #[serde(default)]
    number: u64,
}

#[derive(Debug, Deserialize)]
struct V1Account {
    #[serde(default)]
    balance: Option<u64>,
    #[serde(default)]
    create_time: Option<u64>,
    #[serde(default)]
    latest_opration_time: Option<u64>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    /// TRC-20 balances: one `{contract: amount}` object per token.
    #[serde(default)]
    trc20: Vec<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct V1Accounts {
    #[serde(default)]
    data: Vec<V1Account>,
}

#[derive(Debug, Deserialize)]
struct WalletContract {
    #[serde(default)]
    name: Option<String>,
}

#[async_trait]
impl AccountProvider for TronGrid {
    fn name(&self) -> &str {
        &self.name
    }

    fn chain(&self) -> Chain {
        Chain::Tron
    }

    async fn tip_height(&self) -> Result<u64> {
        let b: BlockHeader = self.get("/wallet/getblock?detail=false").await?;
        b.block_header
            .map(|h| h.raw_data.number)
            .filter(|n| *n > 0)
            .ok_or_else(|| self.bad("latest block without a number"))
    }

    /// Activity counts from TronGrid are lower bounds: it has no counters, so they are the
    /// rows of one newest page (exact below the page size, 200). Tronscan counts exactly.
    async fn account(&self, address: &Address) -> Result<AccountSummary> {
        require_chain(Chain::Tron, address)?;
        let accounts: V1Accounts = self.get(&format!("/v1/accounts/{address}")).await?;
        let mut summary = AccountSummary {
            address: address.clone(),
            is_contract: false,
            contract_name: None,
            tx_count: 0,
            token_transfer_count: 0,
            balance: 0,
            first_seen: None,
            last_seen: None,
        };
        // Not activated yet: never received anything.
        let Some(a) = accounts.data.into_iter().next() else {
            return Ok(summary);
        };
        summary.balance = u128::from(a.balance.unwrap_or(0));
        summary.first_seen = a.create_time.filter(|t| *t > 0).map(|t| t / 1000);
        summary.last_seen = a.latest_opration_time.filter(|t| *t > 0).map(|t| t / 1000);
        summary.is_contract = a.kind.as_deref() == Some("Contract");
        if summary.is_contract {
            let c: WalletContract = self
                .get(&format!("/wallet/getcontract?value={address}&visible=true"))
                .await?;
            summary.contract_name = c.name.filter(|n| !n.trim().is_empty());
        }
        summary.tx_count = self.counts(address, List::Txs).await?;
        summary.token_transfer_count = self.counts(address, List::Trc20).await?;
        Ok(summary)
    }

    /// TRC-20 balances from the account (decimals and symbols from the token list); tokens
    /// TronGrid knows no decimals for, or with amounts beyond 128 bits (spam), are skipped.
    async fn token_balances(&self, address: &Address) -> Result<Vec<TokenBalance>> {
        require_chain(Chain::Tron, address)?;
        let accounts: V1Accounts = self.get(&format!("/v1/accounts/{address}")).await?;
        let Some(a) = accounts.data.into_iter().next() else {
            return Ok(Vec::new());
        };
        let mut raw: Vec<(Address, String)> = Vec::new();
        for m in a.trc20 {
            for (contract, value) in m {
                if let Ok(c) = Address::parse(Chain::Tron, &contract) {
                    raw.push((c, value));
                }
            }
        }
        let contracts: Vec<Address> = raw.iter().map(|(c, _)| c.clone()).collect();
        let mut assets = HashMap::new();
        // A few contracts a request (spam tokens can make the list long).
        for chunk in contracts.chunks(20) {
            assets.extend(self.token_info(chunk).await?);
        }
        let mut out = Vec::new();
        for (c, value) in raw {
            let Some(asset) = assets.get(&c) else {
                continue;
            };
            match Amount::from_raw_str(&value, asset.decimals) {
                Ok(v) if v.raw > 0 => out.push(TokenBalance {
                    asset: asset.clone(),
                    amount: v.raw,
                }),
                _ => {}
            }
        }
        Ok(out)
    }

    async fn history(
        &self,
        address: &Address,
        token: Option<&Address>,
        cursor: Option<&str>,
    ) -> Result<HistoryPage> {
        require_chain(Chain::Tron, address)?;
        if let Some(t) = token {
            require_chain(Chain::Tron, t)?;
        }
        self.history_page(address, token, cursor).await
    }

    async fn tx(&self, hash: &str) -> Result<AccountTx> {
        let hash = normalize_tx_hash(Chain::Tron, hash)?;
        let tx: WalletTx = self
            .get(&format!("/wallet/gettransactionbyid?value={hash}"))
            .await?;
        let (Some(_), Some(raw)) = (&tx.tx_id, tx.raw_data) else {
            return Err(ProviderError::NotFound(format!("Tron transaction {hash}")));
        };
        let info = self.info(&hash).await?;
        let Some(c) = raw.contract.first() else {
            return Err(self.bad(format!("{hash}: transaction without a contract")));
        };
        let v = &c.parameter.value;
        let from = self.tron(&v.owner_address)?;
        let to = match c.kind.as_str() {
            "TransferContract" => v.to_address.as_deref().map(|a| self.tron(a)).transpose()?,
            "TriggerSmartContract" => v
                .contract_address
                .as_deref()
                .map(|a| self.tron(a))
                .transpose()?,
            _ => None,
        };
        let method = match (c.kind.as_str(), v.data.as_deref()) {
            ("TriggerSmartContract", Some(d)) if d.len() >= 8 => Some(format!("0x{}", &d[..8])),
            _ => None,
        };
        let block = match info.block_number {
            None => None,
            Some(n) => {
                let b: BlockHeader = self
                    .get(&format!("/wallet/getblock?id_or_num={n}&detail=false"))
                    .await?;
                let id = b
                    .block_id
                    .ok_or_else(|| self.bad(format!("block {n} without an id")))?;
                Some(BlockRef {
                    height: n,
                    hash: id.to_ascii_lowercase(),
                    time: info.block_time_stamp.unwrap_or(0) / 1000,
                })
            }
        };
        let success = block.is_some()
            && tx.ret.first().and_then(|r| r.contract_ret.as_deref()) == Some("SUCCESS");
        let (height, time) = block.as_ref().map_or((0, 0), |b| (b.height, b.time));
        let trx = Asset::native(Chain::Tron);
        let mut transfers = Vec::new();
        if success {
            let top = match c.kind.as_str() {
                "TransferContract" => v.amount,
                "TriggerSmartContract" => v.call_value,
                "CreateSmartContract" => v.new_contract.as_ref().and_then(|n| n.call_value),
                _ => None,
            };
            let recipient = match c.kind.as_str() {
                "CreateSmartContract" => info
                    .contract_address
                    .as_deref()
                    .map(|a| self.tron(a))
                    .transpose()?,
                _ => to.clone(),
            };
            if let (Some(a), Some(r)) = (top.filter(|a| *a > 0), recipient) {
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: 0,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: from.clone(),
                    to: r,
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(a), trx.decimals),
                    kind: TransferKind::Native,
                });
            }
            for (k, it) in info.internal_transactions.iter().enumerate() {
                if it.rejected {
                    continue;
                }
                let amount: u64 = it
                    .call_value_info
                    .iter()
                    .filter(|c| c.token_id.is_none())
                    .filter_map(|c| c.call_value)
                    .sum();
                if amount == 0 {
                    continue;
                }
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: k as u32 + 1,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: self.tron(&it.caller_address)?,
                    to: self.tron(&it.transfer_to_address)?,
                    asset: trx.clone(),
                    amount: Amount::new(u128::from(amount), trx.decimals),
                    kind: TransferKind::Internal,
                });
            }
            // TRC-20 Transfer events (three topics; TRC-721 has four).
            let events: Vec<(u32, &Log)> = info
                .log
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    l.topics.len() == 3 && l.topics[0].trim_start_matches("0x") == TRANSFER_TOPIC
                })
                .map(|(i, l)| (i as u32, l))
                .collect();
            let contracts: Vec<Address> = events
                .iter()
                .filter_map(|(_, l)| self.tron(&l.address).ok())
                .collect();
            let assets = self.token_info(&contracts).await?;
            let mut skipped = 0usize;
            for (i, l) in events {
                let contract = self.tron(&l.address)?;
                let Some(asset) = assets.get(&contract) else {
                    skipped += 1;
                    continue;
                };
                let word = |t: &str| {
                    let t = t.trim_start_matches("0x");
                    t.get(t.len().saturating_sub(40)..)
                        .unwrap_or("")
                        .to_string()
                };
                let Some(raw) = hex_u128(&l.data) else {
                    skipped += 1;
                    continue;
                };
                if raw == 0 {
                    continue;
                }
                transfers.push(Transfer {
                    tx_hash: hash.clone(),
                    index: i,
                    block_height: height,
                    tx_index: 0,
                    time,
                    from: self.tron(&word(&l.topics[1]))?,
                    to: self.tron(&word(&l.topics[2]))?,
                    asset: asset.clone(),
                    amount: Amount::new(raw, asset.decimals),
                    kind: TransferKind::Token,
                });
            }
            if skipped > 0 {
                tracing::warn!(
                    tx = %hash,
                    skipped,
                    "TRC-20 transfers of unknown tokens or with amounts beyond 128 bits skipped"
                );
            }
        }
        sort_transfers(&mut transfers);
        Ok(AccountTx {
            chain: Chain::Tron,
            hash,
            block,
            tx_index: 0,
            from,
            to,
            success,
            fee: u128::from(info.fee.unwrap_or(0)),
            method,
            transfers,
        })
    }

    async fn recent(&self, address: &Address, cursor: Option<&str>) -> Result<HistoryPage> {
        require_chain(Chain::Tron, address)?;
        self.recent_page(address, cursor).await
    }
}

#[cfg(test)]
mod tests;
