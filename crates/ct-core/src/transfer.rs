//! Account-model value movements (Ethereum, Tron).
//!
//! Account chains have no coins to follow: an address holds a balance per asset, and value
//! moves by transfers between addresses. Tracing follows an address's own history of one
//! asset in order (`docs/decisions/0012-account-tracing.md`), so every movement carries its
//! exact position on the chain.

use serde::{Deserialize, Serialize};

use crate::address::Address;
use crate::amount::Amount;
use crate::asset::Asset;
use crate::chain::Chain;
use crate::utxo::BlockRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    /// Top-level native transfer (the transaction's `value`).
    Native,
    /// Native transfer made by a contract during execution (trace / internal tx).
    Internal,
    /// Token transfer event (ERC-20 / TRC-20 `Transfer`).
    Token,
}

/// Where a movement sits on the chain: block, transaction position in the block, and the
/// movement's position in the transaction. Orders an address's history exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChainPosition {
    pub block_height: u64,
    /// Position of the transaction in its block.
    pub tx_index: u32,
    /// Position within the transaction (log index or trace index). Fees use 0 and come
    /// before the transaction's transfers.
    pub index: u32,
}

/// One movement of value between two accounts in a successful transaction. Always an
/// on-chain fact. Movements of failed transactions are never reported as transfers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Transfer {
    pub tx_hash: String,
    /// Position within the transaction (log index or trace index) so multiple transfers in
    /// one transaction stay distinct and ordered.
    pub index: u32,
    pub block_height: u64,
    /// Position of the transaction in its block (0 when the source does not say; then
    /// several transactions of one block keep the source's order).
    #[serde(default)]
    pub tx_index: u32,
    /// Unix seconds.
    pub time: u64,
    pub from: Address,
    pub to: Address,
    pub asset: Asset,
    pub amount: Amount,
    pub kind: TransferKind,
}

impl Transfer {
    pub fn position(&self) -> ChainPosition {
        ChainPosition {
            block_height: self.block_height,
            tx_index: self.tx_index,
            index: self.index.saturating_add(1),
        }
    }
}

/// A transaction fee paid in the native coin by the sender of a transaction (also when the
/// transaction failed). Fees lower the native balance without a transfer to anyone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FeePayment {
    pub tx_hash: String,
    pub block_height: u64,
    #[serde(default)]
    pub tx_index: u32,
    pub time: u64,
    pub payer: Address,
    /// Native base units (wei, sun).
    pub amount: u128,
}

impl FeePayment {
    pub fn position(&self) -> ChainPosition {
        ChainPosition {
            block_height: self.block_height,
            tx_index: self.tx_index,
            index: 0,
        }
    }
}

/// Facts about an account-model address, as the data source reports them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub address: Address,
    /// The address holds contract code (or is a Tron contract account).
    pub is_contract: bool,
    /// Name in the contract's verified source code, when the source has it. A fact about
    /// the code, not an attribution of who runs it.
    pub contract_name: Option<String>,
    /// Transactions sent by or to the address (native and contract calls), all time.
    pub tx_count: u64,
    /// Token transfers in or out, all time.
    pub token_transfer_count: u64,
    /// Current native balance in base units.
    pub balance: u128,
    /// First and latest activity (Unix seconds), when the source says.
    pub first_seen: Option<u64>,
    pub last_seen: Option<u64>,
}

/// An address's current balance of one token, as the data source reports it now (not at the
/// time of a trace).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBalance {
    pub asset: Asset,
    /// Base units.
    pub amount: u128,
}

/// One transaction on an account chain with every value movement in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTx {
    pub chain: Chain,
    pub hash: String,
    /// `None` while unconfirmed.
    pub block: Option<BlockRef>,
    /// Position of the transaction in its block.
    pub tx_index: u32,
    pub from: Address,
    /// `None` for a contract creation.
    pub to: Option<Address>,
    /// Failed transactions pay their fee but move no value (`transfers` is then empty).
    pub success: bool,
    /// Fee paid by `from`, in native base units.
    pub fee: u128,
    /// Function called on a contract, when known (decoded name or 4-byte selector).
    pub method: Option<String>,
    /// Every value movement of the transaction: native, internal and token transfers.
    pub transfers: Vec<Transfer>,
}

/// One page of an address's history of one asset, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HistoryPage {
    /// Transfers of the asset to or from the address (failed transactions excluded).
    pub transfers: Vec<Transfer>,
    /// For the native asset: fees the address paid, including for failed transactions and
    /// for transactions that moved only tokens. Empty for tokens.
    pub fees: Vec<FeePayment>,
    /// Opaque cursor for the next page; `None` when this is the last page.
    pub next: Option<String>,
}
