//! `chaintrail eth|tron address` and `… tx`: account-chain lookups.

use std::fmt::Write as _;

use anyhow::Result;
use ct_core::time::format_utc;
use ct_core::{Address, Amount, Asset, Chain, LabelLookup, TransferKind};
use ct_providers::AccountProvider;
use ct_providers::account::normalize_tx_hash;

use crate::lookup::describe_label;

fn units(a: &Asset, v: u128) -> String {
    format!(
        "{} {}",
        Amount::new(v, a.decimals).to_decimal_string(),
        a.symbol
    )
}

fn kind(k: TransferKind) -> &'static str {
    match k {
        TransferKind::Native => "native",
        TransferKind::Internal => "internal",
        TransferKind::Token => "token",
    }
}

/// `address` plus its label, if any.
fn named(labels: &dyn LabelLookup, a: &Address) -> String {
    match labels.lookup(a) {
        Some(l) => format!("{a} [{}]", describe_label(&l)),
        None => a.to_string(),
    }
}

pub async fn account_address(
    p: &dyn AccountProvider,
    labels: &dyn LabelLookup,
    chain: Chain,
    input: &str,
    cursor: Option<&str>,
    json: bool,
) -> Result<String> {
    let address = Address::parse(chain, input.trim())?;
    let summary = p.account(&address).await?;
    let page = p.recent(&address, cursor).await?;
    let mut out = String::new();
    if json {
        let doc = serde_json::json!({ "summary": summary, "recent": page });
        writeln!(out, "{}", serde_json::to_string_pretty(&doc)?)?;
        return Ok(out);
    }
    let native = Asset::native(chain);
    writeln!(out, "Address   {address}")?;
    if let Some(l) = labels.lookup(&address) {
        writeln!(out, "Label     {}", describe_label(&l))?;
    }
    writeln!(out, "Source    {}", p.name())?;
    if summary.is_contract {
        let name = summary.contract_name.as_deref().unwrap_or("unverified");
        writeln!(out, "Contract  yes ({name})")?;
    }
    writeln!(out, "Txs       {}", summary.tx_count)?;
    writeln!(out, "Token txs {}", summary.token_transfer_count)?;
    writeln!(out, "Balance   {}", units(&native, summary.balance))?;
    if let (Some(a), Some(b)) = (summary.first_seen, summary.last_seen) {
        writeln!(out, "Active    {} – {}", format_utc(a), format_utc(b))?;
    }
    writeln!(out)?;
    writeln!(
        out,
        "{:<24} {:>3} {:>32}  {:<8} counterparty / tx",
        "time", "dir", "amount", "kind"
    )?;
    for t in &page.transfers {
        let (dir, other) = if t.from == address && t.to == address {
            ("self", &t.to)
        } else if t.to == address {
            ("in", &t.from)
        } else {
            ("out", &t.to)
        };
        writeln!(
            out,
            "{:<24} {dir:>3} {:>32}  {:<8} {}",
            format_utc(t.time),
            units(&t.asset, t.amount.raw),
            kind(t.kind),
            named(labels, other)
        )?;
        writeln!(
            out,
            "{:<24} {:>3} {:>32}  {:<8} {}",
            "", "", "", "", t.tx_hash
        )?;
    }
    if page.transfers.is_empty() {
        writeln!(out, "(no movements)")?;
    }
    if let Some(next) = &page.next {
        writeln!(out, "… older movements: --cursor {next}")?;
    }
    Ok(out)
}

pub async fn account_tx(
    p: &dyn AccountProvider,
    labels: &dyn LabelLookup,
    chain: Chain,
    hash: &str,
    json: bool,
) -> Result<String> {
    let hash = normalize_tx_hash(chain, hash)?;
    let tx = p.tx(&hash).await?;
    let mut out = String::new();
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&tx)?)?;
        return Ok(out);
    }
    let native = Asset::native(chain);
    writeln!(out, "Tx        {}", tx.hash)?;
    writeln!(out, "Source    {}", p.name())?;
    match &tx.block {
        Some(b) => writeln!(out, "Block     {} ({})", b.height, format_utc(b.time))?,
        None => writeln!(out, "Block     unconfirmed")?,
    }
    writeln!(
        out,
        "Status    {}",
        if tx.success {
            "succeeded"
        } else {
            "failed (only the fee was paid)"
        }
    )?;
    writeln!(out, "From      {}", named(labels, &tx.from))?;
    match &tx.to {
        Some(to) => writeln!(out, "To        {}", named(labels, to))?,
        None => writeln!(out, "To        (contract creation)")?,
    }
    if let Some(m) = &tx.method {
        writeln!(out, "Method    {m}")?;
    }
    writeln!(out, "Fee       {}", units(&native, tx.fee))?;
    writeln!(out)?;
    if tx.transfers.is_empty() {
        writeln!(out, "No value moved.")?;
        return Ok(out);
    }
    writeln!(out, "Transfers")?;
    for t in &tx.transfers {
        writeln!(
            out,
            "  #{:<4} {:<8} {}",
            t.index,
            kind(t.kind),
            units(&t.asset, t.amount.raw)
        )?;
        if let Some(c) = &t.asset.contract {
            writeln!(out, "         token {c}")?;
        }
        writeln!(out, "         from  {}", named(labels, &t.from))?;
        writeln!(out, "         to    {}", named(labels, &t.to))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ct_trace::NoLabels;
    use ct_trace::account::testing::{MemoryAccount, atx, eth, ether, hash, token};

    fn provider() -> MemoryAccount {
        MemoryAccount::new([
            atx(
                1,
                100,
                0,
                &eth(1),
                21_000,
                &[(eth(1), eth(2), token(500), 5_000_000)],
            ),
            atx(
                2,
                101,
                0,
                &eth(2),
                21_000,
                &[(eth(2), eth(3), ether(), 10u128.pow(18))],
            ),
        ])
    }

    #[tokio::test]
    async fn address_lists_newest_first_with_direction() {
        let p = provider();
        let out = account_address(&p, &NoLabels, Chain::Ethereum, eth(2).as_str(), None, false)
            .await
            .unwrap();
        let first = out.find("out").unwrap();
        let second = out.find(" in ").unwrap();
        assert!(first < second, "{out}");
        assert!(out.contains("1 ETH"), "{out}");
        assert!(out.contains(&eth(3).to_string()), "{out}");
        assert!(!out.contains("older movements"), "{out}");
    }

    #[tokio::test]
    async fn tx_shows_fee_and_transfers_exactly() {
        let p = provider();
        let out = account_tx(
            &p,
            &NoLabels,
            Chain::Ethereum,
            &hash(1).to_uppercase(),
            false,
        )
        .await
        .unwrap();
        assert!(out.contains("succeeded"), "{out}");
        assert!(out.contains("token"), "{out}");
        assert!(out.contains(&eth(500).to_string()), "{out}");
        assert!(out.contains("Fee       0.000000000000021 ETH"), "{out}");
        let json = account_tx(&p, &NoLabels, Chain::Ethereum, &hash(1), true)
            .await
            .unwrap();
        assert!(json.contains("\"hash\""), "{json}");
    }
}
