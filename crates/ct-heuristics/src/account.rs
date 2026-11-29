//! Account-chain (Ethereum, Tron) heuristics (`docs/TRACING.md` §4).

use ct_core::{AccountSummary, Address, Confidence, EntityCategory};

use crate::btc::ServiceHint;

/// Activity (transactions or token transfers, whichever is larger) for a Medium "likely
/// service" hint. Same thresholds as Bitcoin's busy wallets.
pub const ACCOUNT_SERVICE_MEDIUM: u64 = 1_000;
/// Activity for a High hint.
pub const ACCOUNT_SERVICE_HIGH: u64 = 10_000;

/// A busy address is a likely service (exchange hot wallet, payment processor, …).
pub fn service_from_account(s: &AccountSummary) -> Option<ServiceHint> {
    let activity = s.tx_count.max(s.token_transfer_count);
    let confidence = if activity >= ACCOUNT_SERVICE_HIGH {
        Confidence::High
    } else if activity >= ACCOUNT_SERVICE_MEDIUM {
        Confidence::Medium
    } else {
        return None;
    };
    Some(ServiceHint {
        category: EntityCategory::UnknownService,
        confidence,
        evidence: vec![
            format!(
                "address has {} transactions and {} token transfers (busy wallet)",
                s.tx_count, s.token_transfer_count
            ),
            "counted over the address's whole history to date, not only up to this transfer".into(),
        ],
    })
}

/// Verified contract names of smart-contract wallets: contracts that hold their owners' funds
/// the way a plain address does (a Safe multisig: `GnosisSafeProxy` for Safe 1.0 to 1.3,
/// `SafeProxy` for 1.4). Funds in one are not pooled with other people's; payments out of it
/// are its owners', so a trace follows them as through any wallet (TRACING.md §4).
pub const CONTRACT_WALLET_NAMES: &[&str] = &["GnosisSafeProxy", "SafeProxy"];

/// Whether a contract is a smart-contract wallet, by its verified name (exact match: a
/// contract can name itself anything, but only a verified source carries this name, and the
/// wallet is followed, never stopped at, so a false match costs a longer trace, not a wrong
/// endpoint).
pub fn contract_wallet(s: &AccountSummary) -> bool {
    s.is_contract
        && s.contract_name
            .as_deref()
            .is_some_and(|n| CONTRACT_WALLET_NAMES.contains(&n.trim()))
}

/// One movement of an address's history of one asset, as the deposit check sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move<'a> {
    In { from: &'a Address, amount: u128 },
    Out { to: &'a Address, amount: u128 },
}

/// A forwarded balance may leave this much behind (per mille of the payment) and still
/// count as "everything": deposit sweeps of the native coin keep a little for fees.
pub const SWEEP_LEFTOVER_PER_MILLE: u128 = 10;
/// Sweeps and distinct senders for a High deposit-address reading.
pub const DEPOSIT_HIGH_SWEEPS: usize = 3;
pub const DEPOSIT_HIGH_SENDERS: usize = 2;

/// An exchange-style deposit address (TRACING.md §4.1): it receives from others and every
/// payment it makes forwards (nearly) its whole balance to one wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepositPattern {
    /// Where every sweep went (the service's collecting wallet).
    pub destination: Address,
    pub sweeps: usize,
    pub senders: usize,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
}

/// Checks the deposit-address pattern on an address's history of one asset (oldest first).
/// `destination_is_service` says whether the common destination is a busy or labelled
/// service wallet; without that the pattern is only an owner emptying their wallet.
pub fn deposit_pattern(
    history: &[Move<'_>],
    destination_is_service: impl Fn(&Address) -> bool,
) -> Option<DepositPattern> {
    let mut balance: u128 = 0;
    let mut destination: Option<&Address> = None;
    let mut sweeps = 0usize;
    let mut senders: Vec<&Address> = Vec::new();
    for m in history {
        match m {
            Move::In { from, amount } => {
                balance += amount;
                if !senders.contains(from) {
                    senders.push(from);
                }
            }
            Move::Out { to, amount } => {
                match destination {
                    None => destination = Some(to),
                    Some(d) if d == *to => {}
                    Some(_) => return None,
                }
                let left = balance.saturating_sub(*amount);
                if left.saturating_mul(1_000) > amount.saturating_mul(SWEEP_LEFTOVER_PER_MILLE) {
                    return None;
                }
                balance = left;
                sweeps += 1;
            }
        }
    }
    let destination = destination?;
    // Funds came from someone other than the collecting wallet.
    let outside = senders.iter().filter(|s| **s != destination).count();
    if sweeps == 0 || outside == 0 || !destination_is_service(destination) {
        return None;
    }
    let confidence = if sweeps >= DEPOSIT_HIGH_SWEEPS && outside >= DEPOSIT_HIGH_SENDERS {
        Confidence::High
    } else {
        Confidence::Medium
    };
    Some(DepositPattern {
        destination: destination.clone(),
        sweeps,
        senders: outside,
        confidence,
        evidence: vec![
            format!(
                "every payment from this address ({sweeps}) forwarded its whole balance to {destination}"
            ),
            format!("it received from {outside} other address(es)"),
            format!("{destination} is a busy or labelled service wallet"),
        ],
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn safe_multisigs_are_wallets() {
        let mut s = AccountSummary {
            address: Address::parse(
                ct_core::Chain::Ethereum,
                "0x1db92e2eebc8e0c075a02bea49a2935bcd2dfcf4",
            )
            .unwrap(),
            is_contract: true,
            contract_name: Some("GnosisSafeProxy".into()),
            tx_count: 10,
            token_transfer_count: 0,
            balance: 0,
            first_seen: None,
            last_seen: None,
        };
        assert!(contract_wallet(&s));
        s.contract_name = Some("SafeProxy".into());
        assert!(contract_wallet(&s));
        s.contract_name = Some("UniswapV2Pair".into());
        assert!(!contract_wallet(&s));
        s.contract_name = None;
        assert!(!contract_wallet(&s));
        s.contract_name = Some("SafeProxy".into());
        s.is_contract = false;
        assert!(!contract_wallet(&s));
    }

    use super::*;
    use ct_core::Chain;

    fn a(n: u8) -> Address {
        Address::parse(
            Chain::Ethereum,
            &format!("0x{}", format!("{n:02x}").repeat(20)),
        )
        .unwrap()
    }

    fn summary(tx: u64, tokens: u64) -> AccountSummary {
        AccountSummary {
            address: a(1),
            is_contract: false,
            contract_name: None,
            tx_count: tx,
            token_transfer_count: tokens,
            balance: 0,
            first_seen: None,
            last_seen: None,
        }
    }

    #[test]
    fn busy_accounts_are_services() {
        assert!(service_from_account(&summary(10, 999)).is_none());
        assert_eq!(
            service_from_account(&summary(10, 1_000))
                .unwrap()
                .confidence,
            Confidence::Medium
        );
        assert_eq!(
            service_from_account(&summary(25_000, 0))
                .unwrap()
                .confidence,
            Confidence::High
        );
    }

    #[test]
    fn deposit_addresses_forward_everything_to_one_service() {
        let (user, user2, hot, other) = (a(1), a(2), a(3), a(4));
        let busy = |d: &Address| *d == hot;
        // One deposit, one full sweep: Medium.
        let h = [
            Move::In {
                from: &user,
                amount: 500,
            },
            Move::Out {
                to: &hot,
                amount: 500,
            },
        ];
        let p = deposit_pattern(&h, busy).unwrap();
        assert_eq!(
            (p.sweeps, p.senders, p.confidence),
            (1, 1, Confidence::Medium)
        );
        // Three sweeps from two senders: High.
        let h = [
            Move::In {
                from: &user,
                amount: 500,
            },
            Move::Out {
                to: &hot,
                amount: 500,
            },
            Move::In {
                from: &user2,
                amount: 70,
            },
            Move::Out {
                to: &hot,
                amount: 70,
            },
            Move::In {
                from: &user,
                amount: 30,
            },
            Move::Out {
                to: &hot,
                amount: 30,
            },
        ];
        assert_eq!(
            deposit_pattern(&h, busy).unwrap().confidence,
            Confidence::High
        );
        // Keeps a part: not a sweep.
        let h = [
            Move::In {
                from: &user,
                amount: 500,
            },
            Move::Out {
                to: &hot,
                amount: 400,
            },
        ];
        assert!(deposit_pattern(&h, busy).is_none());
        // Pays two places: an ordinary wallet.
        let h = [
            Move::In {
                from: &user,
                amount: 500,
            },
            Move::Out {
                to: &hot,
                amount: 250,
            },
            Move::Out {
                to: &other,
                amount: 250,
            },
        ];
        assert!(deposit_pattern(&h, busy).is_none());
        // Forwards everything, but to a quiet wallet: an owner moving funds.
        let h = [
            Move::In {
                from: &user,
                amount: 500,
            },
            Move::Out {
                to: &other,
                amount: 500,
            },
        ];
        assert!(deposit_pattern(&h, busy).is_none());
        // A little left for fees still counts as everything (1%).
        let h = [
            Move::In {
                from: &user,
                amount: 1_000,
            },
            Move::Out {
                to: &hot,
                amount: 995,
            },
        ];
        assert!(deposit_pattern(&h, busy).is_some());
    }
}
