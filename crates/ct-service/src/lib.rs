//! The application service: everything the desktop app and `chaintrail serve` can ask for.
//!
//! One method per UI command, each taking a request struct and returning a view struct
//! (`views.rs`). Both front ends call exactly these methods, so they behave identically.

pub mod cases;
pub mod error;
mod fsutil;
pub mod labels;
pub mod views;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use ct_core::time::format_utc;
use ct_core::{Address, Chain, ScriptType};
use ct_heuristics::btc::{TxShape, classify, detect_change, is_peel_step};
use ct_labels::{LabelIndex, LabelRecord};
use ct_providers::account::normalize_tx_hash;
use ct_providers::bitcoin::normalize_txid;
use ct_providers::{AccountProvider, BitcoinProvider, ProviderError};
use ct_trace::{Progress, Seed, TraceConfig};

pub use error::{ErrorKind, Result, ServiceError};
use views::*;

/// How to build the service.
#[derive(Debug, Clone, Default)]
pub struct ServiceConfig {
    /// SQLite cache file; `None` uses the default location.
    pub cache: Option<PathBuf>,
    /// Do not use a cache at all.
    pub no_cache: bool,
    /// Extra folder of label packs.
    pub extra_labels: Option<PathBuf>,
    /// Folder of case files; `None` uses `cases` in the app's data folder.
    pub cases: Option<PathBuf>,
}

pub struct AppService {
    provider: Box<dyn BitcoinProvider>,
    /// Ethereum and Tron sources, one per chain.
    accounts: Vec<Box<dyn AccountProvider>>,
    labels: RwLock<Arc<LabelIndex>>,
    config: ServiceConfig,
    cache_path: Option<PathBuf>,
    warnings: RwLock<Vec<String>>,
    cases: Option<cases::CaseStore>,
}

impl AppService {
    pub fn new(config: ServiceConfig) -> Result<Self> {
        let live = ct_providers::default_bitcoin_provider()?;
        let mut warnings = Vec::new();
        let mut store = None;
        let (provider, cache_path): (Box<dyn BitcoinProvider>, _) = if config.no_cache {
            (Box::new(live), None)
        } else {
            let path = match &config.cache {
                Some(p) => p.clone(),
                None => ct_store::Store::default_path().ok_or_else(|| {
                    ServiceError::internal("no user data folder found; choose a cache file")
                })?,
            };
            match open_cache(&path, &mut warnings) {
                Some(s) => {
                    store = Some(s.clone());
                    (
                        Box::new(ct_store::CachedBitcoin::new(
                            live,
                            s,
                            ct_store::CachePolicy::default(),
                        )),
                        Some(path),
                    )
                }
                None => (Box::new(live), None),
            }
        };
        // Ethereum and Tron share one HTTP client (per-host request spacing) and the cache.
        let http = ct_providers::default_http_client()?;
        let cached = |p: ct_providers::FallbackAccount| -> Box<dyn AccountProvider> {
            match &store {
                Some(s) => Box::new(ct_store::CachedAccount::new(
                    p,
                    s.clone(),
                    ct_store::CachePolicy::default(),
                )),
                None => Box::new(p),
            }
        };
        let ethereum = cached(ct_providers::ethereum_provider(http.clone()));
        let tron = cached(ct_providers::tron_provider(http));
        let service = Self::with_provider(provider, config, cache_path)?
            .with_account_provider(ethereum)
            .with_account_provider(tron);
        service
            .warnings
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .extend(warnings);
        Ok(service)
    }

    /// Use a specific provider (tests, replay).
    pub fn with_provider(
        provider: Box<dyn BitcoinProvider>,
        config: ServiceConfig,
        cache_path: Option<PathBuf>,
    ) -> Result<Self> {
        let (index, problems) = labels::load_index(config.extra_labels.as_deref())?;
        let cases = config
            .cases
            .clone()
            .or_else(|| Some(ct_store::app_data_dir()?.join("cases")))
            .map(cases::CaseStore::new);
        Ok(AppService {
            provider,
            accounts: Vec::new(),
            labels: RwLock::new(Arc::new(index)),
            config,
            cache_path,
            warnings: RwLock::new(problems),
            cases,
        })
    }

    /// Adds (or replaces) the source for an account chain (Ethereum, Tron).
    pub fn with_account_provider(mut self, provider: Box<dyn AccountProvider>) -> Self {
        let chain = provider.chain();
        self.accounts.retain(|p| p.chain() != chain);
        self.accounts.push(provider);
        self
    }

    fn account_provider(&self, chain: Chain) -> Result<&dyn AccountProvider> {
        self.accounts
            .iter()
            .find(|p| p.chain() == chain)
            .map(|p| p.as_ref())
            .ok_or_else(|| ServiceError::invalid(format!("{chain} is not available in this build")))
    }

    fn labels(&self) -> Arc<LabelIndex> {
        self.labels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn reload_labels(&self) -> Result<()> {
        let (index, problems) = labels::load_index(self.config.extra_labels.as_deref())?;
        *self.labels.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(index);
        let mut w = self.warnings.write().unwrap_or_else(|e| e.into_inner());
        w.retain(|x| !x.starts_with("label pack "));
        w.extend(problems);
        Ok(())
    }

    pub fn status(&self) -> StatusView {
        let labels = self.labels();
        StatusView {
            version: env!("CARGO_PKG_VERSION").to_string(),
            provider: self.provider.name().to_string(),
            account_sources: self
                .accounts
                .iter()
                .map(|p| SourceView {
                    chain: p.chain(),
                    name: p.name().to_string(),
                })
                .collect(),
            cache: self.cache_path.as_ref().map(|p| p.display().to_string()),
            labelled_addresses: labels.len(),
            packs: labels.packs().len(),
            user_labels_dir: labels::user_labels_dir().map(|p| p.display().to_string()),
            warnings: self
                .warnings
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    /// Work out whether the user pasted an address or a transaction id, and on which chain.
    /// Bitcoin and Tron transaction ids look alike (64 hex characters): Bitcoin is asked
    /// first, then Tron.
    pub async fn resolve(&self, req: ResolveRequest) -> Result<ResolveView> {
        let q = req.query.trim();
        let hex64 = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if let Some(body) = q.strip_prefix("0x").or_else(|| q.strip_prefix("0X"))
            && hex64(body)
        {
            return Ok(ResolveView::Transaction {
                txid: normalize_tx_hash(Chain::Ethereum, q)?,
                chain: Chain::Ethereum,
            });
        }
        if hex64(q) {
            let id = q.to_ascii_lowercase();
            let bitcoin = self.provider.tx(&id).await;
            let tron = match (&bitcoin, self.account_provider(Chain::Tron)) {
                (Err(ProviderError::NotFound(_)), Ok(tron)) => Some(tron.tx(&id).await),
                _ => None,
            };
            return match (bitcoin, tron) {
                (Ok(_), _) => Ok(ResolveView::Transaction {
                    txid: id,
                    chain: Chain::Bitcoin,
                }),
                (_, Some(Ok(_))) => Ok(ResolveView::Transaction {
                    txid: id,
                    chain: Chain::Tron,
                }),
                (Err(ProviderError::NotFound(_)), Some(Err(ProviderError::NotFound(_))))
                | (Err(ProviderError::NotFound(_)), None) => Err(ServiceError::new(
                    ErrorKind::NotFound,
                    "No Bitcoin or Tron transaction has this id.",
                )),
                // A source could not answer: Bitcoin, as the transaction page will say if
                // it is not there.
                _ => Ok(ResolveView::Transaction {
                    txid: id,
                    chain: Chain::Bitcoin,
                }),
            };
        }
        let address = Address::detect(q).map_err(|e| {
            ServiceError::invalid(format!("Not a transaction id or a supported address ({e})"))
        })?;
        Ok(ResolveView::Address {
            chain: address.chain(),
            supported: address.chain() == Chain::Bitcoin
                || self.account_provider(address.chain()).is_ok(),
            address: address.to_string(),
        })
    }

    pub async fn btc_address(&self, req: AddressRequest) -> Result<AddressView> {
        let address = Address::parse(Chain::Bitcoin, &req.address)?;
        let summary = self.provider.address_summary(&address).await?;
        let mut txs = Vec::new();
        for _ in 0..req.pages.clamp(1, 20) {
            let after = txs.last().map(|t: &ct_core::UtxoTx| t.txid.clone());
            let page = self
                .provider
                .address_txs(&address, after.as_deref())
                .await?;
            if page.is_empty() {
                break;
            }
            txs.extend(page);
        }
        let transactions = txs
            .iter()
            .map(|t| {
                let received: u64 = t
                    .outputs
                    .iter()
                    .filter(|o| o.address.as_ref() == Some(&address))
                    .map(|o| o.value)
                    .sum();
                let sent: u64 = t
                    .inputs
                    .iter()
                    .filter(|i| i.address.as_ref() == Some(&address))
                    .map(|i| i.value)
                    .sum();
                TxBrief {
                    txid: t.txid.clone(),
                    height: t.block.as_ref().map(|b| b.height),
                    time: t.block.as_ref().map(|b| b.time),
                    net: received as i64 - sent as i64,
                    fee: t.fee,
                    inputs: t.inputs.len(),
                    outputs: t.outputs.len(),
                }
            })
            .collect::<Vec<_>>();
        let labels = self.labels();
        Ok(AddressView {
            address: address.to_string(),
            chain: Chain::Bitcoin,
            balance: summary.balance() as u64,
            more: (transactions.len() as u64) < summary.tx_count,
            labels: labels.all(&address).into_iter().map(label_view).collect(),
            summary,
            transactions,
        })
    }

    pub async fn btc_tx(&self, req: TxRequest) -> Result<TxView> {
        let txid = normalize_txid(&req.txid)?;
        let tx = self.provider.tx(&txid).await?;
        let spends = self.provider.outspends(&txid).await?;
        let labels = self.labels();
        let label_of =
            |a: Option<&Address>| a.and_then(|a| labels.all(a).into_iter().next().map(label_view));
        let shape = classify(&tx);
        let change = detect_change(&tx);
        let peel = is_peel_step(&tx, change.as_ref());
        Ok(TxView {
            txid: tx.txid.clone(),
            block: tx.block.clone(),
            fee: tx.fee,
            vsize: tx.vsize,
            total_in: tx.total_in(),
            total_out: tx.total_out(),
            shape: shape_view(&shape),
            change: change.map(|c| ChangeView {
                output: c.output,
                confidence: c.confidence,
                evidence: c.evidence,
            }),
            peel,
            inputs: tx
                .inputs
                .iter()
                .map(|i| InputView {
                    address: i.address.as_ref().map(ToString::to_string),
                    value: i.value,
                    script_type: i.script_type.as_ref().map(script_name),
                    prev_txid: i.prev_txid.clone(),
                    prev_vout: i.prev_vout,
                    coinbase: i.is_coinbase,
                    label: label_of(i.address.as_ref()),
                })
                .collect(),
            outputs: tx
                .outputs
                .iter()
                .map(|o| {
                    let s = spends.get(o.index as usize);
                    OutputView {
                        index: o.index,
                        address: o.address.as_ref().map(ToString::to_string),
                        value: o.value,
                        script_type: script_name(&o.script_type),
                        label: label_of(o.address.as_ref()),
                        spendable: o.script_type.is_spendable(),
                        spent: s.is_some_and(|s| s.spent),
                        spent_by: s.and_then(|s| s.spending_txid.clone()),
                        spent_height: s.and_then(|s| s.block.as_ref().map(|b| b.height)),
                    }
                })
                .collect(),
        })
    }

    pub async fn btc_trace(
        &self,
        req: TraceRequest,
        progress: &mut (dyn FnMut(Progress) + Send),
    ) -> Result<TraceView> {
        self.btc_trace_stoppable(req, progress, &std::sync::atomic::AtomicBool::new(false))
            .await
    }

    /// As [`Self::btc_trace`]; setting `stop` ends the trace early: what was found so far is
    /// reported and the branches still open are "not followed: trace stopped by you".
    pub async fn btc_trace_stoppable(
        &self,
        req: TraceRequest,
        progress: &mut (dyn FnMut(Progress) + Send),
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<TraceView> {
        let txid = normalize_txid(&req.txid)?;
        let seed = match (
            req.vout,
            req.to.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(_), Some(_)) => {
                return Err(ServiceError::invalid(
                    "choose either an output number or a recipient address, not both",
                ));
            }
            (Some(vout), None) => Seed::Output { txid, vout },
            (None, Some(to)) => Seed::Payment {
                txid,
                address: Address::parse(Chain::Bitcoin, to)?,
            },
            (None, None) => Seed::Tx { txid },
        };
        let defaults = TraceConfig::default();
        let config = TraceConfig {
            direction: req.direction,
            max_hops: req.max_hops.unwrap_or(defaults.max_hops).clamp(1, 100),
            max_txs: req.max_txs.unwrap_or(defaults.max_txs).clamp(1, 5_000),
            min_amount: req.min_sats,
            check_addresses: req.check_addresses.unwrap_or(true),
            // A share of 0 is passed on (and refused), never read as "the whole output".
            seed_share: req.share_sats,
            mixed_in: req.mixed_in.as_deref().map(normalize_txid).transpose()?,
            continued_from: req
                .continued_from
                .as_deref()
                .map(normalize_trail)
                .transpose()?,
            as_of_height: req.as_of_height,
            ..defaults
        };
        if let Some(h) = req.as_of_height {
            check_as_of(h, self.provider.tip_height().await.ok())?;
        }
        let labels = self.labels();
        let provider = ct_providers::bitcoin::Stoppable::new(self.provider.as_ref(), stop);
        let report =
            ct_trace::trace_bitcoin(&provider, labels.as_ref(), seed, config, progress).await?;
        let graph = ct_trace::graph::build(&report);
        let generated_at = now_secs();
        let data = TraceData {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            chain: Chain::Bitcoin,
            source: self.provider.name().to_string(),
            tip_height: self.provider.tip_height().await.ok(),
            cached: self.cache_path.is_some(),
            labels: self.label_data(&labels),
            as_of_height: req.as_of_height,
        };
        Ok(TraceView {
            report,
            graph,
            generated_at,
            data: Some(data),
        })
    }

    /// An Ethereum or Tron transaction with every value movement in it.
    pub async fn account_tx(&self, req: AccountTxRequest) -> Result<AccountTxView> {
        let p = self.account_provider(req.chain)?;
        let hash = normalize_tx_hash(req.chain, &req.hash)?;
        let tx = p.tx(&hash).await?;
        let labels = self.labels();
        let label_of = |a: &Address| labels.all(a).into_iter().next().map(label_view);
        Ok(AccountTxView {
            chain: tx.chain,
            hash: tx.hash.clone(),
            block: tx.block.clone(),
            success: tx.success,
            from: tx.from.to_string(),
            to: tx.to.as_ref().map(ToString::to_string),
            from_label: label_of(&tx.from),
            to_label: tx.to.as_ref().and_then(label_of),
            fee: tx.fee,
            fee_asset: AssetView::from(&ct_core::Asset::native(tx.chain)),
            method: tx.method.clone(),
            transfers: tx
                .transfers
                .iter()
                .map(|t| TransferView {
                    index: t.index,
                    kind: t.kind,
                    from: t.from.to_string(),
                    to: t.to.to_string(),
                    from_label: label_of(&t.from),
                    to_label: label_of(&t.to),
                    asset: AssetView::from(&t.asset),
                    amount: t.amount.raw,
                })
                .collect(),
        })
    }

    /// An account-chain address: facts, labels and one page of its activity, newest first.
    pub async fn account_address(&self, req: AccountAddressRequest) -> Result<AccountAddressView> {
        let p = self.account_provider(req.chain)?;
        let address = Address::parse(req.chain, req.address.trim())?;
        let cursor = req
            .cursor
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let summary = p.account(&address).await?;
        let page = p.recent(&address, cursor).await?;
        // Current token balances with the first page (a failure is shown, not fatal).
        let (tokens, tokens_error) = if cursor.is_none() {
            match p.token_balances(&address).await {
                Ok(t) => (
                    Some(
                        t.iter()
                            .map(|b| TokenBalanceView {
                                asset: AssetView::from(&b.asset),
                                amount: b.amount,
                            })
                            .collect(),
                    ),
                    None,
                ),
                Err(e) => (None, Some(e.to_string())),
            }
        } else {
            (None, None)
        };
        let labels = self.labels();
        let transfers = page
            .transfers
            .iter()
            .map(|t| {
                let (direction, counterparty) = if t.from == address && t.to == address {
                    ("self", &t.to)
                } else if t.to == address {
                    ("in", &t.from)
                } else {
                    ("out", &t.to)
                };
                AddressTransferView {
                    tx_hash: t.tx_hash.clone(),
                    block_height: t.block_height,
                    time: t.time,
                    direction: direction.to_string(),
                    counterparty: counterparty.to_string(),
                    counterparty_label: labels.all(counterparty).into_iter().next().map(label_view),
                    kind: t.kind,
                    asset: AssetView::from(&t.asset),
                    amount: t.amount.raw,
                }
            })
            .collect();
        Ok(AccountAddressView {
            chain: req.chain,
            address: address.to_string(),
            native: AssetView::from(&ct_core::Asset::native(req.chain)),
            summary: AccountSummaryView {
                is_contract: summary.is_contract,
                contract_name: summary.contract_name,
                tx_count: summary.tx_count,
                token_transfer_count: summary.token_transfer_count,
                balance: summary.balance,
                first_seen: summary.first_seen,
                last_seen: summary.last_seen,
            },
            labels: labels.all(&address).into_iter().map(label_view).collect(),
            transfers,
            next: page.next,
            tokens,
            tokens_error,
        })
    }

    pub async fn account_trace(
        &self,
        req: AccountTraceRequest,
        progress: &mut (dyn FnMut(Progress) + Send),
    ) -> Result<AccountTraceView> {
        let p = self.account_provider(req.chain)?;
        self.account_trace_with(p, req, progress).await
    }

    /// As [`Self::account_trace`]; setting `stop` ends the trace early with what was found.
    pub async fn account_trace_stoppable(
        &self,
        req: AccountTraceRequest,
        progress: &mut (dyn FnMut(Progress) + Send),
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<AccountTraceView> {
        let p = self.account_provider(req.chain)?;
        let stoppable = ct_providers::account::Stoppable::new(p, stop);
        let mut view = self.account_trace_with(&stoppable, req, progress).await?;
        // A stopped trace still records the chain tip (the stoppable source refuses it).
        if let Some(d) = view.data.as_mut()
            && d.tip_height.is_none()
        {
            d.tip_height = p.tip_height().await.ok();
        }
        Ok(view)
    }

    /// Runs an account trace on a given source (the stoppable wrapper, a replay).
    pub async fn account_trace_with(
        &self,
        provider: &dyn AccountProvider,
        req: AccountTraceRequest,
        progress: &mut (dyn FnMut(Progress) + Send),
    ) -> Result<AccountTraceView> {
        use ct_trace::account::{AccountSeed, AccountTraceConfig, trace_account};
        let chain = req.chain;
        let units = |s: &Option<String>, what: &str| -> Result<Option<u128>> {
            match s.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => Ok(None),
                Some(v) => v.parse::<u128>().map(Some).map_err(|_| {
                    ServiceError::invalid(format!("{what} must be a whole number of base units"))
                }),
            }
        };
        let token = match req
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => None,
            Some(t) => Some(Address::parse(chain, t)?),
        };
        let seed = AccountSeed {
            tx_hash: normalize_tx_hash(chain, &req.hash)?,
            to: Address::parse(chain, req.to.trim())?,
            token,
        };
        let defaults = AccountTraceConfig::default();
        let config = AccountTraceConfig {
            direction: req.direction,
            max_hops: req.max_hops.unwrap_or(defaults.max_hops).clamp(1, 100),
            max_addresses: req
                .max_addresses
                .unwrap_or(defaults.max_addresses)
                .clamp(1, 2_000),
            max_history: req
                .max_history
                .unwrap_or(defaults.max_history)
                .clamp(10, 100_000),
            min_amount: units(&req.min_units, "The minimum")?,
            rule: req.rule.unwrap_or_default(),
            check_addresses: req.check_addresses.unwrap_or(true),
            // A share of 0 is passed on (and refused), never read as "the whole transfer".
            seed_share: units(&req.share_units, "The share to follow")?,
            mixed_in: req
                .mixed_in
                .as_deref()
                .map(|m| normalize_tx_hash(chain, m))
                .transpose()?,
            continued_from: req
                .continued_from
                .as_deref()
                .map(|t| normalize_account_trail(chain, t))
                .transpose()?,
            as_of_height: req.as_of_height,
            ..defaults
        };
        if let Some(h) = req.as_of_height {
            check_as_of(h, provider.tip_height().await.ok())?;
        }
        let labels = self.labels();
        let report = trace_account(provider, labels.as_ref(), seed, config, progress).await?;
        let graph = ct_trace::account::graph::build(&report);
        let generated_at = now_secs();
        let data = TraceData {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            chain,
            source: provider.name().to_string(),
            tip_height: provider.tip_height().await.ok(),
            cached: self.cache_path.is_some(),
            labels: self.label_data(&labels),
            as_of_height: req.as_of_height,
        };
        Ok(AccountTraceView {
            report,
            graph,
            generated_at,
            data: Some(data),
        })
    }

    pub fn label_lookup(&self, req: LabelLookupRequest) -> Result<Vec<LabelView>> {
        let address = Address::detect(&req.address)?;
        Ok(self
            .labels()
            .all(&address)
            .into_iter()
            .map(label_view)
            .collect())
    }

    pub fn label_packs(&self) -> Vec<PackView> {
        self.labels()
            .packs()
            .iter()
            .map(|p| PackView {
                id: p.meta.id.clone(),
                title: p.meta.title.clone(),
                source: p.meta.source.clone(),
                licence: p.meta.licence.clone(),
                as_of: p.meta.as_of.clone(),
                labels: p.labels,
                origin: p.origin.clone(),
                category: p.meta.category,
                confidence: p.meta.confidence,
                digest: p.digest.clone(),
            })
            .collect()
    }

    /// The label data in use, as a trace records it.
    fn label_data(&self, labels: &LabelIndex) -> LabelDataView {
        let user = labels::user_labels_dir();
        LabelDataView {
            digest: labels.digest(),
            labelled_addresses: labels.len(),
            packs: labels
                .packs()
                .iter()
                .map(|p| {
                    let path = std::path::Path::new(&p.origin);
                    let builtin = p.origin == "built-in";
                    PackRef {
                        id: p.meta.id.clone(),
                        title: p.meta.title.clone(),
                        as_of: p.meta.as_of.clone(),
                        labels: p.labels,
                        origin: if builtin {
                            "built-in"
                        } else if user.as_deref().is_some_and(|u| path.starts_with(u)) {
                            "user"
                        } else {
                            "extra"
                        }
                        .to_string(),
                        // Built-in packs name their file in data/labels, so their digest
                        // can be checked against the published file.
                        file: p.file.clone(),
                        digest: p.digest.clone(),
                    }
                })
                .collect(),
        }
    }

    /// Add a label to the user's own pack and reload.
    pub fn label_add(&self, req: AddLabelRequest) -> Result<Vec<LabelView>> {
        let address = Address::detect(&req.address)?;
        let dir = labels::user_labels_dir()
            .ok_or_else(|| ServiceError::internal("no user data folder found"))?;
        labels::add_user_label(
            &dir,
            &address,
            &req.entity,
            req.category,
            req.confidence,
            req.note,
            req.source,
        )?;
        self.reload_labels()?;
        self.label_lookup(LabelLookupRequest {
            address: address.to_string(),
        })
    }

    /// Download the latest OFAC list into the user labels folder and reload.
    pub async fn update_ofac(&self) -> Result<OfacUpdateView> {
        let dir = labels::user_labels_dir()
            .ok_or_else(|| ServiceError::internal("no user data folder found"))?;
        let xml = labels::download_ofac().await?;
        let path = dir.join("ofac-sdn.toml");
        let (pack, stats) = labels::write_ofac_pack(&xml, &path)?;
        self.reload_labels()?;
        Ok(OfacUpdateView {
            as_of: pack.pack.as_of,
            addresses: stats.addresses,
            entries: stats.entries,
            unsupported: stats.unsupported,
            reassigned: stats.reassigned,
            invalid: stats.invalid,
            path: path.display().to_string(),
        })
    }
}

/// Case files (ADR-0013): one method per UI command, as for everything else.
impl AppService {
    fn case_store(&self) -> Result<&cases::CaseStore> {
        self.cases.as_ref().ok_or_else(|| {
            ServiceError::internal("no user data folder found, so cases cannot be kept")
        })
    }

    pub fn case_list(&self) -> Result<cases::CaseListView> {
        Ok(self.case_store()?.list())
    }

    pub fn case_create(&self, req: cases::CaseCreateRequest) -> Result<cases::CaseFile> {
        self.case_store()?.create(req)
    }

    pub fn case_get(&self, req: cases::CaseIdRequest) -> Result<cases::CaseFile> {
        self.case_store()?.get(&req.id)
    }

    pub fn case_update(&self, req: cases::CaseUpdateRequest) -> Result<cases::CaseFile> {
        self.case_store()?.update(req)
    }

    pub fn case_delete(&self, req: cases::CaseIdRequest) -> Result<()> {
        self.case_store()?.delete(&req.id)
    }

    /// Save a trace (its request and the result as shown) into a case.
    pub fn case_add_trace(&self, req: cases::CaseAddTraceRequest) -> Result<cases::CaseFile> {
        self.case_store()?.add_trace(req)
    }

    pub fn case_trace(&self, req: cases::CaseTraceRequest) -> Result<cases::CaseTraceView> {
        self.case_store()?.trace(&req.id, &req.trace)
    }

    pub fn case_update_trace(&self, req: cases::CaseUpdateTraceRequest) -> Result<cases::CaseFile> {
        self.case_store()?.update_trace(req)
    }

    pub fn case_remove_trace(&self, req: cases::CaseTraceRequest) -> Result<cases::CaseFile> {
        self.case_store()?.remove_trace(&req.id, &req.trace)
    }

    /// Write or remove a note on an address or transaction in a case.
    pub fn case_annotate(&self, req: cases::CaseAnnotateRequest) -> Result<cases::CaseFile> {
        self.case_store()?.annotate(req)
    }

    /// The whole case in one file (to keep with other records or open on another computer).
    pub fn case_export(&self, req: cases::CaseIdRequest) -> Result<cases::CaseExport> {
        self.case_store()?.export(&req.id)
    }

    /// Add an exported case as a new case.
    pub fn case_import(&self, req: cases::CaseImportRequest) -> Result<cases::CaseFile> {
        self.case_store()?.import(req.bundle)
    }
}

/// Continuations keep the chain of seeds back to the first trace ("first > … > previous").
/// Past this many, the first and the latest are kept.
const MAX_TRAIL: usize = 12;

/// A chain of trace seeds separated by " > ", each normalised.
/// A block to trace as of must exist: at or below the current tip (when the source says).
fn check_as_of(height: u64, tip: Option<u64>) -> Result<()> {
    match tip {
        Some(tip) if height > tip => Err(ServiceError::invalid(format!(
            "block {height} is not mined yet (the chain is at block {tip})"
        ))),
        _ => Ok(()),
    }
}

fn normalize_trail(text: &str) -> Result<String> {
    let mut parts: Vec<String> = text
        .split(" > ")
        .map(normalize_seed)
        .collect::<Result<_>>()?;
    if parts.len() > MAX_TRAIL {
        parts.drain(1..parts.len() - (MAX_TRAIL - 1));
    }
    Ok(parts.join(" > "))
}

/// A chain of account-trace seeds ("hash → address (SYMBOL)", as reports write them)
/// separated by " > ", each checked and normalised, at most `MAX_TRAIL` long.
fn normalize_account_trail(chain: Chain, text: &str) -> Result<String> {
    let mut parts: Vec<String> = text
        .split(" > ")
        .map(|part| {
            let bad = || ServiceError::invalid(format!("not a trace seed: {part}"));
            let (hash, rest) = part.split_once('→').ok_or_else(bad)?;
            let rest = rest.trim();
            let (address, symbol) = match rest.split_once(' ') {
                Some((a, s)) => (a, Some(s.trim())),
                None => (rest, None),
            };
            let hash = normalize_tx_hash(chain, hash.trim())?;
            let address = Address::parse(chain, address)?;
            Ok(match symbol {
                None => format!("{hash} → {address}"),
                Some(s) => {
                    let sym = s
                        .strip_prefix('(')
                        .and_then(|s| s.strip_suffix(')'))
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= 16
                                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
                        })
                        .ok_or_else(bad)?;
                    format!("{hash} → {address} ({sym})")
                }
            })
        })
        .collect::<Result<_>>()?;
    if parts.len() > MAX_TRAIL {
        parts.drain(1..parts.len() - (MAX_TRAIL - 1));
    }
    Ok(parts.join(" > "))
}

/// A trace seed as written in reports ("txid", "txid:vout" or "txid → address"), checked and
/// normalised so only a real seed is recorded as the trace a continuation came from.
fn normalize_seed(text: &str) -> Result<String> {
    let (tx, address) = match text.split_once('→') {
        Some((tx, address)) => (tx.trim(), Some(address.trim())),
        None => (text.trim(), None),
    };
    let (txid, vout) = match tx.split_once(':') {
        Some((txid, vout)) => {
            let vout: u32 = vout
                .parse()
                .map_err(|_| ServiceError::invalid(format!("not an output number: {vout}")))?;
            (txid, Some(vout))
        }
        None => (tx, None),
    };
    let txid = normalize_txid(txid)?;
    Ok(match (vout, address) {
        (Some(_), Some(_)) => {
            return Err(ServiceError::invalid(format!("not a trace seed: {text}")));
        }
        (Some(vout), None) => format!("{txid}:{vout}"),
        (None, Some(address)) => format!(
            "{txid} → {}",
            Address::parse(Chain::Bitcoin, address)?.as_str()
        ),
        (None, None) => txid,
    })
}

fn label_view(r: &LabelRecord) -> LabelView {
    LabelView {
        entity: r.entity.clone(),
        category: r.category,
        category_name: r.category.as_str().to_string(),
        confidence: r.confidence,
        pack: r.pack_id.clone(),
        source: r.source.clone(),
        as_of: r.as_of.clone(),
        note: r.note.clone(),
    }
}

fn script_name(s: &ScriptType) -> String {
    match s {
        ScriptType::P2pk => "p2pk".into(),
        ScriptType::P2pkh => "p2pkh".into(),
        ScriptType::P2sh => "p2sh".into(),
        ScriptType::P2wpkh => "p2wpkh".into(),
        ScriptType::P2wsh => "p2wsh".into(),
        ScriptType::P2tr => "p2tr".into(),
        ScriptType::Multisig => "multisig".into(),
        ScriptType::OpReturn => "op_return".into(),
        ScriptType::Other(o) => o.clone(),
    }
}

fn shape_view(shape: &TxShape) -> ShapeView {
    let (kind, coinjoin_confidence, evidence) = match shape {
        TxShape::Coinbase => ("coinbase", None, vec![]),
        TxShape::CoinJoin(i) => ("coinjoin", Some(i.confidence), i.evidence.clone()),
        TxShape::WhirlpoolTx0(i) => ("whirlpool_tx0", Some(i.confidence), i.evidence.clone()),
        TxShape::Consolidation { .. } => ("consolidation", None, vec![]),
        TxShape::BatchPayout { .. } => ("batch_payout", None, vec![]),
        TxShape::Simple => ("simple", None, vec![]),
    };
    ShapeView {
        kind: kind.into(),
        description: shape.describe(),
        service_confidence: shape.service_confidence(),
        coinjoin_confidence,
        evidence,
    }
}

/// Human-readable date for messages.
/// Open the cache. A damaged file is moved aside (`<name>.broken-<time>`) and a new one
/// started; if the cache still cannot be used (in use by another program, disk full), the
/// app runs without it. Either way the problem is reported, never a failure to start.
fn open_cache(path: &std::path::Path, warnings: &mut Vec<String>) -> Option<ct_store::Store> {
    let first = match ct_store::Store::open(path) {
        Ok(s) => return Some(s),
        // Written by a newer ChainTrail: never moved aside (it is not damaged, and that
        // version still needs it); this one runs without a cache.
        Err(e @ ct_store::StoreError::SchemaTooNew { .. }) => {
            warnings.push(format!(
                "The cache was written by a newer version of ChainTrail ({e}); running without it. Update ChainTrail to use it again."
            ));
            return None;
        }
        Err(e) => e.to_string(),
    };
    let damaged = [
        "not a database",
        "malformed",
        "corrupt",
        "file is not a database",
    ]
    .iter()
    .any(|k| first.contains(k));
    if damaged {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let aside = path.with_extension(format!("broken-{stamp}"));
        if std::fs::rename(path, &aside).is_ok() {
            match ct_store::Store::open(path) {
                Ok(s) => {
                    warnings.push(format!(
                        "The cache was damaged ({first}); it was moved to {} and a new one started.",
                        aside.display()
                    ));
                    return Some(s);
                }
                Err(e) => {
                    warnings.push(format!(
                        "The cache could not be recreated ({e}); running without it."
                    ));
                    return None;
                }
            }
        }
    }
    warnings.push(format!(
        "The cache could not be opened ({first}); running without it (slower, nothing is kept)."
    ));
    None
}

/// The time now, in Unix seconds.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn date(unix: u64) -> String {
    format_utc(unix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ct_core::LabelLookup;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d =
            std::env::temp_dir().join(format!("ct-service-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn damaged_cache_is_moved_aside_but_a_newer_one_is_kept() {
        let dir = temp_dir("cache");
        // Damaged: moved aside, a new cache started.
        let bad = dir.join("bad.sqlite");
        std::fs::write(&bad, b"this is not a database at all, just text....").unwrap();
        let mut warnings = Vec::new();
        assert!(open_cache(&bad, &mut warnings).is_some());
        assert!(warnings[0].contains("damaged"), "{warnings:?}");
        assert!(
            std::fs::read_dir(&dir).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("broken-"))
        );
        // Written by a newer version (schema 999): left in place, run without a cache.
        let newer = dir.join("newer.sqlite");
        drop(ct_store::Store::open(&newer).unwrap());
        let mut bytes = std::fs::read(&newer).unwrap();
        bytes[60..64].copy_from_slice(&999u32.to_be_bytes());
        std::fs::write(&newer, &bytes).unwrap();
        let mut warnings = Vec::new();
        assert!(open_cache(&newer, &mut warnings).is_none());
        assert!(warnings[0].contains("newer version"), "{warnings:?}");
        assert_eq!(std::fs::read(&newer).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use ct_trace::testing::{MemoryBitcoin, addr, tx, txid};

    fn service() -> AppService {
        let t1 = tx(
            &txid(1),
            100,
            &[(&txid(900), 0, &addr(1), 100_010_000)],
            &[(&addr(2), 100_000_000)],
        );
        let t2 = tx(
            &txid(2),
            101,
            &[(&txid(1), 0, &addr(2), 100_000_000)],
            &[(&addr(3), 99_990_000)],
        );
        AppService::with_provider(
            Box::new(MemoryBitcoin::new([t1, t2])),
            ServiceConfig::default(),
            None,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn resolves_queries() {
        let s = service();
        // A Bitcoin transaction the source knows.
        assert!(matches!(
            s.resolve(ResolveRequest { query: format!(" {} ", txid(1).to_uppercase()) }).await.unwrap(),
            ResolveView::Transaction { txid: t, chain: Chain::Bitcoin } if t == txid(1)
        ));
        // 0x + 64 hex: Ethereum.
        assert!(matches!(
            s.resolve(ResolveRequest {
                query: format!("0x{}", "A".repeat(64))
            })
            .await
            .unwrap(),
            ResolveView::Transaction {
                chain: Chain::Ethereum,
                ..
            }
        ));
        // Unknown on Bitcoin, no Tron source in this test: not found.
        assert!(
            s.resolve(ResolveRequest {
                query: "b".repeat(64)
            })
            .await
            .is_err()
        );
        assert!(matches!(
            s.resolve(ResolveRequest {
                query: "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t".into()
            })
            .await
            .unwrap(),
            ResolveView::Address {
                supported: false,
                ..
            }
        ));
        let err = s
            .resolve(ResolveRequest {
                query: "hello".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
        assert!(s.status().labelled_addresses > 40_000);
    }

    #[tokio::test]
    async fn account_tx_and_trace_views() {
        use ct_trace::account::testing::{MemoryAccount, atx, eth, ether, hash, token};
        let tok = token(500);
        let p = MemoryAccount::new([
            atx(
                1,
                100,
                0,
                &eth(1),
                21_000,
                &[(eth(1), eth(2), tok.clone(), 5_000_000)],
            ),
            atx(
                2,
                101,
                0,
                &eth(2),
                21_000,
                &[(eth(2), eth(3), tok.clone(), 5_000_000)],
            ),
            atx(
                3,
                102,
                0,
                &eth(4),
                0,
                &[(eth(4), eth(5), ether(), 10u128.pow(20))],
            ),
        ]);
        let s = service().with_account_provider(Box::new(p));
        let v = s
            .account_tx(AccountTxRequest {
                chain: Chain::Ethereum,
                hash: hash(1).to_uppercase().replace("0X", "0x"),
            })
            .await
            .unwrap();
        assert_eq!(v.transfers.len(), 1);
        assert_eq!(v.transfers[0].asset.symbol, "TOK");
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"amount\":\"5000000\""), "{json}");
        let req = |to: u16, token: Option<String>, tx: u32| AccountTraceRequest {
            chain: Chain::Ethereum,
            hash: hash(tx),
            to: eth(to).to_string(),
            token,
            direction: ct_trace::Direction::Forward,
            max_hops: None,
            max_addresses: None,
            max_history: None,
            min_units: Some("1".into()),
            rule: None,
            check_addresses: Some(true),
            share_units: None,
            mixed_in: None,
            continued_from: None,
            as_of_height: None,
        };
        let t = s
            .account_trace(req(2, Some(eth(500).to_string()), 1), &mut |_| {})
            .await
            .unwrap();
        assert_eq!(t.report.seed_amount, 5_000_000);
        assert_eq!(t.report.leads[0].address, Some(eth(3)));
        assert!(!t.graph.edges.is_empty());
        let d = t.data.as_ref().unwrap();
        // The memory source puts its tip 100 blocks past its last transaction.
        assert_eq!((d.chain, d.tip_height), (Chain::Ethereum, Some(202)));
        let json = serde_json::to_value(&t).unwrap();
        let back: AccountTraceView = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), json);
        // 100 ETH in wei does not fit a JavaScript number: written as a string.
        let t = s.account_trace(req(5, None, 3), &mut |_| {}).await.unwrap();
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains("\"seed_amount\":\"100000000000000000000\""));
        // Bad input is refused with a clear message.
        let mut bad = req(2, None, 1);
        bad.min_units = Some("0.5".into());
        assert!(s.account_trace(bad, &mut |_| {}).await.is_err());
        let mut tron = req(2, None, 1);
        tron.chain = Chain::Tron;
        let e = s.account_trace(tron, &mut |_| {}).await.unwrap_err();
        assert!(e.message.contains("not available"), "{}", e.message);
        // The address page: newest first, with direction and counterparty, paged.
        let a = s
            .account_address(AccountAddressRequest {
                chain: Chain::Ethereum,
                address: eth(2).to_string().to_uppercase().replace("0X", "0x"),
                cursor: None,
            })
            .await
            .unwrap();
        assert_eq!(a.address, eth(2).to_string());
        assert_eq!(a.native.symbol, "ETH");
        assert_eq!(a.transfers.len(), 2);
        assert_eq!(a.transfers[0].direction, "out");
        assert_eq!(a.transfers[0].counterparty, eth(3).to_string());
        assert_eq!(a.transfers[1].direction, "in");
        assert_eq!(a.transfers[1].counterparty, eth(1).to_string());
        assert!(a.next.is_none());
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains("\"amount\":\"5000000\""), "{json}");
    }

    #[test]
    fn account_trails_are_checked_and_normalised() {
        let h = "AB".repeat(32);
        let t = format!(
            "0x{h} → 0x00000000000000000000000000000000000000AA (USDT) > 0x{h} → 0x0000000000000000000000000000000000000002"
        );
        let n = normalize_account_trail(Chain::Ethereum, &t).unwrap();
        let lower = "ab".repeat(32);
        assert_eq!(
            n,
            format!(
                "0x{lower} → 0x00000000000000000000000000000000000000aa (USDT) > 0x{lower} → 0x0000000000000000000000000000000000000002"
            )
        );
        for bad in [
            "nonsense".to_string(),
            format!("0x{h} → bc1qxyz"),
            format!("0x{h} → 0x0000000000000000000000000000000000000002 (<script>)"),
            format!("{h} → TVmYFoST9AGCoxryWJCfMSa6wB2fzkqm2d"),
        ] {
            assert!(
                normalize_account_trail(Chain::Ethereum, &bad).is_err(),
                "{bad}"
            );
        }
        let long = vec![format!("{lower} → TVmYFoST9AGCoxryWJCfMSa6wB2fzkqm2d"); 30].join(" > ");
        let n = normalize_account_trail(Chain::Tron, &long).unwrap();
        assert_eq!(n.split(" > ").count(), MAX_TRAIL);
    }

    #[tokio::test]
    async fn account_address_pages_newest_first() {
        use ct_trace::account::testing::{MemoryAccount, atx, eth, ether};
        let txs = (1..=5u32).map(|n| {
            atx(
                n,
                100 + u64::from(n),
                0,
                &eth(1),
                21_000,
                &[(eth(1), eth(2), ether(), u128::from(n))],
            )
        });
        let s = service().with_account_provider(Box::new(MemoryAccount::new(txs).with_page(2)));
        let req = |cursor: Option<String>| AccountAddressRequest {
            chain: Chain::Ethereum,
            address: eth(2).to_string(),
            cursor,
        };
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let v = s.account_address(req(cursor)).await.unwrap();
            seen.extend(v.transfers.iter().map(|t| t.amount));
            match v.next {
                Some(n) => cursor = Some(n),
                None => break,
            }
        }
        assert_eq!(seen, [5, 4, 3, 2, 1]);
        let bad = s
            .account_address(AccountAddressRequest {
                chain: Chain::Ethereum,
                address: "bc1qnotanethaddress".into(),
                cursor: None,
            })
            .await;
        assert!(bad.is_err());
    }

    #[tokio::test]
    async fn tx_and_trace_views() {
        let s = service();
        let v = s.btc_tx(TxRequest { txid: txid(1) }).await.unwrap();
        assert_eq!(v.outputs.len(), 1);
        assert!(v.outputs[0].spent);
        assert_eq!(v.outputs[0].spent_by.as_deref(), Some(txid(2).as_str()));
        let t = s
            .btc_trace(
                TraceRequest {
                    txid: txid(1),
                    vout: Some(0),
                    to: None,
                    direction: ct_trace::Direction::Forward,
                    max_hops: None,
                    max_txs: None,
                    min_sats: Some(1),
                    check_addresses: Some(false),
                    share_sats: None,
                    mixed_in: None,
                    continued_from: None,
                    as_of_height: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap();
        assert_eq!(t.report.leads.len(), 1);
        assert!(t.graph.nodes.len() >= 2);
        // The trace records what it was made with: the chain tip when it finished and the
        // exact label data (each pack's file digest, and one for all of them).
        let d = t.data.as_ref().unwrap();
        assert_eq!(d.chain, Chain::Bitcoin);
        assert_eq!(d.tip_height, Some(101));
        assert_eq!(d.source, "memory");
        assert!(!d.cached);
        assert_eq!(d.app_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.labels.digest, s.labels().digest());
        assert_eq!(d.labels.digest.len(), 64);
        let builtin = d
            .labels
            .packs
            .iter()
            .find(|p| p.origin == "built-in")
            .unwrap();
        // A built-in pack names its file in data/labels, whose digest it records.
        let file = builtin
            .file
            .as_deref()
            .expect("built-in packs name their file");
        assert!(!file.contains('/') && file.ends_with(".toml"), "{file}");
        let text = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../data/labels")
                .join(file),
        )
        .unwrap();
        assert_eq!(builtin.digest, ct_labels::sha3_hex(&text));
        assert_eq!(d.labels.packs.len(), s.label_packs().len());
        // A saved trace reads back as it was written.
        let json = serde_json::to_value(&t).unwrap();
        let back: TraceView = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), json);
        // Traces saved before the record existed still read.
        let mut old = json.clone();
        old.as_object_mut().unwrap().remove("data");
        assert!(
            serde_json::from_value::<TraceView>(old)
                .unwrap()
                .data
                .is_none()
        );
        // Continuing an earlier trace follows only its share of the output, and keeps the
        // earlier mixing (amounts stay allocations).
        let share = t.report.seed_amount / 4;
        let c = s
            .btc_trace(
                TraceRequest {
                    txid: txid(1),
                    vout: Some(0),
                    to: None,
                    direction: ct_trace::Direction::Forward,
                    max_hops: None,
                    max_txs: None,
                    min_sats: Some(1),
                    check_addresses: Some(false),
                    share_sats: Some(share),
                    mixed_in: Some(txid(9)),
                    continued_from: Some(format!(
                        "{} → 1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2",
                        txid(7).to_uppercase()
                    )),
                    as_of_height: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap();
        assert_eq!(c.report.seed_amount, share);
        assert_eq!(c.report.accounted(), share);
        assert_eq!(c.report.config.seed_share, Some(share));
        assert!(c.report.leads.iter().all(|l| l.mixed_in == Some(txid(9))));
        assert_eq!(
            c.report.config.continued_from,
            Some(format!("{} → 1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2", txid(7)))
        );
        // A chain back to the first trace is kept, each seed checked; very long chains keep
        // the first and the latest.
        assert_eq!(
            normalize_trail(&format!("{}:1 > {}", txid(5).to_uppercase(), txid(7))).unwrap(),
            format!("{}:1 > {}", txid(5), txid(7))
        );
        assert!(normalize_trail(&format!("{} > nope", txid(5))).is_err());
        let long = (0..20)
            .map(|i| format!("{}:{i}", txid(5)))
            .collect::<Vec<_>>();
        let kept = normalize_trail(&long.join(" > ")).unwrap();
        let kept: Vec<&str> = kept.split(" > ").collect();
        assert_eq!(kept.len(), MAX_TRAIL);
        assert_eq!(kept[0], long[0]);
        assert_eq!(kept[MAX_TRAIL - 1], long[19]);
        let bad = s
            .btc_trace(
                TraceRequest {
                    txid: "nope".into(),
                    vout: None,
                    to: None,
                    direction: ct_trace::Direction::Forward,
                    max_hops: None,
                    max_txs: None,
                    min_sats: None,
                    check_addresses: None,
                    share_sats: None,
                    mixed_in: None,
                    continued_from: None,
                    as_of_height: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(bad.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn user_labels_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let a = Address::parse(Chain::Bitcoin, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa").unwrap();
        let path = labels::add_user_label(
            dir.path(),
            &a,
            "Genesis",
            ct_core::EntityCategory::Individual,
            ct_core::Confidence::Low,
            Some("note".into()),
            None,
        )
        .unwrap();
        let mut index = LabelIndex::new();
        index.load_dir(path.parent().unwrap()).unwrap();
        assert_eq!(index.lookup(&a).unwrap().entity, "Genesis");
        assert!(
            labels::add_user_label(
                dir.path(),
                &a,
                "x",
                ct_core::EntityCategory::Individual,
                ct_core::Confidence::Certain,
                None,
                None
            )
            .is_err()
        );
    }
}
