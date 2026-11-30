//! `chaintrail eth trace` / `chaintrail tron trace`: account-chain traces (ADR-0012).

use std::fmt::Write as _;
use std::io::{IsTerminal, Write as _};

use anyhow::{Result, bail};
use ct_core::time::format_utc;
use ct_core::{Address, Amount, Asset, Chain, Claim};
use ct_providers::AccountProvider;
use ct_trace::account::testing::AccountRecorder;
use ct_trace::account::{
    AccountLead, AccountSeed, AccountTraceConfig, AccountTraceReport, AllocationRule, trace_account,
};
use ct_trace::{Direction, LeadKind};

pub struct AccountTraceArgs {
    pub chain: Chain,
    pub hash: String,
    pub to: String,
    pub token: Option<String>,
    pub backward: bool,
    pub max_hops: u32,
    pub max_addresses: u32,
    pub max_history: u32,
    /// Minimum branch in units of the seed asset ("0.5").
    pub min: Option<String>,
    pub rule: String,
    pub no_address_checks: bool,
    /// Save every fetched response here, for offline replay (golden tests, bug reports).
    pub record: Option<std::path::PathBuf>,
    /// Trace as the chain stood at this block (later movements ignored).
    pub as_of: Option<u64>,
}

pub fn parse_rule(s: &str) -> Result<AllocationRule> {
    Ok(match s.to_ascii_lowercase().replace('_', "-").as_str() {
        "pro-rata" | "prorata" | "haircut" => AllocationRule::ProRata,
        "fifo" => AllocationRule::Fifo,
        "lifo" => AllocationRule::Lifo,
        "libr" => AllocationRule::Libr,
        "poison" => AllocationRule::Poison,
        other => bail!("unknown allocation rule {other}: use pro-rata, fifo, lifo, libr or poison"),
    })
}

/// A decimal amount ("12.5") in base units with `decimals`, exactly (no floating point).
pub fn parse_units(s: &str, decimals: u8) -> Result<u128> {
    let t = decimal_point(s, decimals)?;
    let (int, frac) = t.split_once('.').unwrap_or((&t, ""));
    if int.is_empty() && frac.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        bail!("not an amount: {s}");
    }
    if frac.len() > decimals as usize {
        bail!("{s} has more than {decimals} decimals");
    }
    let digits = format!("{int}{frac:0<width$}", width = decimals as usize);
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Ok(0);
    }
    digits
        .parse::<u128>()
        .map_err(|_| anyhow::anyhow!("amount too large: {s}"))
}

/// The amount with a point for decimals and no separators, read as the app's forms read it
/// (`app/ui/src/lib/format.ts`, `parseUnits`): commas are thousands separators in groups of
/// three ("1,000", "12,345.5"), or a decimal comma when there is no point and at most
/// `decimals` digits follow ("0,5"). Anything else with a comma is ambiguous and refused.
pub fn decimal_point(s: &str, decimals: u8) -> Result<String> {
    let t: String = s.trim().chars().filter(|c| !c.is_whitespace()).collect();
    if !t.contains(',') {
        return Ok(t);
    }
    let (int, rest) = match t.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (t.as_str(), None),
    };
    let groups: Vec<&str> = int.split(',').collect();
    let thousands = groups.len() > 1
        && groups[0].len() <= 3
        && groups[0].starts_with(|c: char| ('1'..='9').contains(&c))
        && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_digit()))
        && groups[1..].iter().all(|g| g.len() == 3);
    if thousands {
        return Ok(match rest {
            Some(f) => format!("{}.{f}", groups.concat()),
            None => groups.concat(),
        });
    }
    if rest.is_none()
        && decimals > 0
        && groups.len() == 2
        && !groups[0].is_empty()
        && (1..=decimals as usize).contains(&groups[1].len())
        && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_digit()))
    {
        return Ok(format!("{}.{}", groups[0], groups[1]));
    }
    bail!("{s}: write the amount with a point for decimals (e.g. 1000 or 1.5)")
}

fn units(a: &Asset, v: u128) -> String {
    format!(
        "{} {}",
        Amount::new(v, a.decimals).to_decimal_string(),
        a.symbol
    )
}

fn share(part: u128, whole: u128) -> String {
    if whole == 0 {
        return "-".into();
    }
    let bps = ct_trace::account::allocate::mul_div(part, 10_000, whole);
    format!("{}.{:02}%", bps / 100, bps % 100)
}

pub async fn account_trace(
    p: &dyn AccountProvider,
    labels: &dyn ct_core::LabelLookup,
    args: AccountTraceArgs,
    json: bool,
) -> Result<String> {
    let chain = args.chain;
    let token = args
        .token
        .as_deref()
        .map(|t| Address::parse(chain, t))
        .transpose()?;
    let seed = AccountSeed {
        tx_hash: ct_providers::account::normalize_tx_hash(chain, &args.hash)?,
        to: Address::parse(chain, &args.to)?,
        token,
    };
    // The minimum is given in the seed asset's units: its decimals come from the seed
    // transaction.
    let min_amount = match &args.min {
        None => None,
        Some(m) => {
            let tx = p.tx(&seed.tx_hash).await?;
            let decimals = tx
                .transfers
                .iter()
                .find(|t| t.to == seed.to && t.asset.contract == seed.token)
                .map(|t| t.asset.decimals)
                .unwrap_or(chain.native_decimals());
            Some(parse_units(m, decimals)?)
        }
    };
    let config = AccountTraceConfig {
        direction: if args.backward {
            Direction::Backward
        } else {
            Direction::Forward
        },
        max_hops: args.max_hops,
        max_addresses: args.max_addresses,
        max_history: args.max_history,
        min_amount,
        rule: parse_rule(&args.rule)?,
        check_addresses: !args.no_address_checks,
        as_of_height: args.as_of,
        ..Default::default()
    };
    let show_progress = std::io::stderr().is_terminal();
    let mut progress = |pr: ct_trace::Progress| {
        if show_progress {
            let mut e = std::io::stderr().lock();
            let _ = write!(
                e,
                "\r  read {} address histories · {} addresses queued · {} leads   ",
                pr.txs_examined, pr.pending, pr.leads
            );
            let _ = e.flush();
        }
    };
    let report = match &args.record {
        Some(path) => {
            let recorder = AccountRecorder::new(p);
            let r = trace_account(&recorder, labels, seed, config, &mut progress).await?;
            let json = serde_json::to_string(&recorder.into_recording())?;
            std::fs::write(path, json)?;
            r
        }
        None => trace_account(p, labels, seed, config, &mut progress).await?,
    };
    if show_progress {
        eprint!("\r{:70}\r", "");
    }
    if json {
        return Ok(serde_json::to_string_pretty(&report)?);
    }
    render(&report, p.name())
}

fn render_lead(out: &mut String, n: usize, l: &AccountLead, r: &AccountTraceReport) -> Result<()> {
    writeln!(
        out,
        "{n:>3}. {:>24} {:>8}  {}",
        units(&l.asset, l.amount),
        share(l.seed_equivalent, r.seed_amount),
        l.title
    )?;
    let kind = match &l.kind {
        LeadKind::Endpoint => "endpoint",
        LeadKind::AtRest => "at rest",
        LeadKind::Mined => "origin",
        LeadKind::Burned => "burned",
        LeadKind::Unexplored { .. } => "not followed",
    };
    let basis = match &l.claim {
        Claim::Fact => "on-chain fact".to_string(),
        Claim::Inference { heuristic, .. } => format!("inferred ({heuristic})"),
        Claim::Attribution { source, .. } => format!("label from {source}"),
    };
    writeln!(
        out,
        "      {kind} · {} confidence · {basis} · {} hop(s){}",
        l.confidence,
        l.hops,
        l.first_time
            .map(|t| format!(" · {}", format_utc(t)))
            .unwrap_or_default()
    )?;
    if let Some(a) = &l.address {
        writeln!(out, "      address {a}")?;
    }
    if let Some(t) = &l.tx_hash {
        writeln!(out, "      tx      {t}")?;
    }
    if l.asset != r.seed_asset {
        writeln!(
            out,
            "      swapped stands for {} of the traced {}",
            units(&r.seed_asset, l.seed_equivalent),
            r.seed_asset.symbol
        )?;
    }
    match &l.claim {
        Claim::Inference { evidence, .. } => {
            for e in evidence {
                writeln!(out, "      why     {e}")?;
            }
        }
        Claim::Attribution { url: Some(u), .. } => writeln!(out, "      source  {u}")?,
        _ => {}
    }
    // The amount's own basis, apart from the identification's (every lead kind).
    let said = matches!(&l.claim, Claim::Inference { heuristic, .. } if heuristic.starts_with("allocation."));
    if let Some(m) = &l.mixed_in {
        if l.certain >= l.amount && l.amount > 0 {
            writeln!(
                out,
                "      amount  on-chain fact whatever the rule: the other funds mixed in ({m}) were too small to replace any of it"
            )?;
        } else if l.certain > 0 {
            writeln!(
                out,
                "      amount  an allocation under the {} rule (funds mixed or swapped in {m}); at least {} of it is traced funds whatever the rule",
                r.allocation,
                units(&l.asset, l.certain)
            )?;
        } else if !said {
            writeln!(
                out,
                "      amount  an allocation under the {} rule: the funds were mixed with others (or swapped) in {m}",
                r.allocation
            )?;
        }
    }
    Ok(())
}

fn render(r: &AccountTraceReport, source: &str) -> Result<String> {
    let mut out = String::new();
    let dir = match r.direction {
        Direction::Forward => "Forward trace (where did it go?)",
        Direction::Backward => "Backward trace (where did it come from?)",
    };
    writeln!(out, "{dir} on {}", r.chain)?;
    writeln!(out, "Seed      {}", r.seed)?;
    writeln!(out, "Amount    {}", units(&r.seed_asset, r.seed_amount))?;
    writeln!(
        out,
        "Rule      {} · max {} hops · max {} addresses · history limit {} · ignore branches under {}",
        r.allocation,
        r.config.max_hops,
        r.config.max_addresses,
        r.config.max_history,
        units(&r.seed_asset, r.min_amount)
    )?;
    if let Some(h) = r.config.as_of_height {
        writeln!(
            out,
            "As of     block {h}: later transactions are ignored (address activity is today's)"
        )?;
    }
    writeln!(
        out,
        "Work      {} address histories, {} requests, {} address checks via {source}",
        r.stats.histories, r.stats.requests, r.stats.addresses_checked
    )?;
    writeln!(out)?;
    writeln!(
        out,
        "{}",
        match r.direction {
            Direction::Forward => "LEADS: where the funds ended up",
            Direction::Backward => "LEADS: where the funds came from",
        }
    )?;
    let (open, found): (Vec<&AccountLead>, Vec<&AccountLead>) = r
        .leads
        .iter()
        .partition(|l| matches!(l.kind, LeadKind::Unexplored { .. }));
    if found.is_empty() {
        writeln!(out, "  (none found within the limits)")?;
    }
    for (n, l) in found.iter().enumerate() {
        render_lead(&mut out, n + 1, l, r)?;
    }
    if !open.is_empty() {
        let total: u128 = open.iter().map(|l| l.seed_equivalent).sum();
        writeln!(out)?;
        writeln!(
            out,
            "NOT FOLLOWED: {} in {} branch(es), {} of the funds",
            units(&r.seed_asset, total),
            open.len(),
            share(total, r.seed_amount)
        )?;
        for l in open.iter().take(5) {
            writeln!(
                out,
                "  {:>24}  {}  ({})",
                units(&l.asset, l.amount),
                l.address
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                l.title.trim_start_matches("Not followed: ")
            )?;
        }
        if open.len() > 5 {
            writeln!(out, "  … {} more (use --json for all)", open.len() - 5)?;
        }
        writeln!(
            out,
            "  Raise --max-hops / --max-addresses / --max-history, or trace a branch on its own."
        )?;
    }
    if !r.labels_seen.is_empty() {
        writeln!(out)?;
        writeln!(out, "LABELLED ADDRESSES SEEN")?;
        for l in &r.labels_seen {
            writeln!(
                out,
                "  {}  {} ({}, {} confidence)",
                l.address,
                l.entity,
                l.category.as_str(),
                l.claim.confidence()
            )?;
        }
    }
    writeln!(out)?;
    let leads: u128 = r.leads.iter().map(|l| l.seed_equivalent).sum();
    writeln!(
        out,
        "Accounting  leads {} + fees {} + small branches {} = {}{}",
        units(&r.seed_asset, leads),
        units(&r.seed_asset, r.stats.fees),
        units(&r.seed_asset, r.stats.below_threshold),
        units(&r.seed_asset, r.accounted()),
        if r.config.rule.conserves() {
            String::new()
        } else {
            " (poison: an upper bound, amounts can add up to more)".into()
        }
    )?;
    if r.stats.swaps > 0 {
        writeln!(
            out,
            "Swaps       {} (amounts after a swap stand for a share of the traced amount)",
            r.stats.swaps
        )?;
    }
    if r.stats.shortfalls > 0 {
        writeln!(
            out,
            "Note        {} address(es) spent more than their transfer history shows coming in (rewards, withdrawals): counted as untraced funds",
            r.stats.shortfalls
        )?;
    }
    if r.stats.budget_exhausted {
        writeln!(
            out,
            "Note        address budget used up; raise --max-addresses to go further"
        )?;
    }
    writeln!(
        out,
        "Caution     inferred leads are leads, not proof. Verify each one before acting."
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ct_trace::NoLabels;
    use ct_trace::account::testing::{MemoryAccount, atx, eth, hash, token};

    #[test]
    fn amounts_parse_exactly() {
        assert_eq!(parse_units("1", 18).unwrap(), 10u128.pow(18));
        assert_eq!(parse_units("0.5", 6).unwrap(), 500_000);
        assert_eq!(parse_units("0,000001", 6).unwrap(), 1);
        assert!(parse_units("0.0000001", 6).is_err());
        assert!(parse_units("1e3", 6).is_err());
        // Commas as the app's forms read them: thousands in groups of three, or a decimal
        // comma; anything else is refused, never guessed.
        assert_eq!(parse_units("1,000", 6).unwrap(), 1_000_000_000);
        assert_eq!(parse_units("1,000.5", 6).unwrap(), 1_000_500_000);
        assert_eq!(parse_units("1,000,000", 0).unwrap(), 1_000_000);
        assert_eq!(parse_units("1,5", 6).unwrap(), 1_500_000);
        assert_eq!(parse_units("1,0000", 6).unwrap(), 1_000_000);
        assert!(parse_units("1,,0", 6).is_err());
        assert!(parse_units("1,5.5", 6).is_err());
        assert!(parse_units("0,5", 0).is_err());
        assert!(parse_units("", 6).is_err());
    }

    #[test]
    fn rules_parse() {
        assert_eq!(parse_rule("FIFO").unwrap(), AllocationRule::Fifo);
        assert_eq!(parse_rule("pro_rata").unwrap(), AllocationRule::ProRata);
        assert!(parse_rule("random").is_err());
    }

    #[tokio::test]
    async fn renders_a_trace() {
        let tok = token(500);
        let p = MemoryAccount::new([
            atx(
                1,
                100,
                0,
                &eth(1),
                0,
                &[(eth(1), eth(2), tok.clone(), 5_000_000)],
            ),
            atx(
                2,
                101,
                0,
                &eth(2),
                0,
                &[(eth(2), eth(3), tok.clone(), 5_000_000)],
            ),
        ]);
        let args = AccountTraceArgs {
            chain: Chain::Ethereum,
            hash: hash(1),
            to: eth(2).to_string(),
            token: Some(eth(500).to_string()),
            backward: false,
            max_hops: 8,
            max_addresses: 60,
            max_history: 2_000,
            min: Some("0.000001".into()),
            rule: "pro-rata".into(),
            no_address_checks: false,
            record: None,
            as_of: None,
        };
        let text = account_trace(&p, &NoLabels, args, false).await.unwrap();
        assert!(text.contains("Amount    5 TOK"), "{text}");
        assert!(text.contains("Funds at rest"), "{text}");
        assert!(text.contains("= 5 TOK"), "{text}");
    }
}
