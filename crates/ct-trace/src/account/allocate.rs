//! Which part of each outgoing payment carried traced funds, when an address also holds
//! other money (TRACING.md §5, ADR-0012).
//!
//! An address's history of one asset is replayed in chain order. Incoming transfers are
//! traced (with a colour: which traced inflow they are) or untraced; each outgoing
//! transfer or fee is split into traced parts per colour under the chosen rule. All
//! arithmetic is exact integer arithmetic on base units, rounding down, with the remainder of
//! a split going to its largest part.

use serde::{Deserialize, Serialize};

/// How the traced part of each outgoing payment is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationRule {
    /// Each payment carries the traced share of the balance ("haircut"). No payment is
    /// overstated. The default.
    #[default]
    ProRata,
    /// First in, first out.
    Fifo,
    /// Last in, first out.
    Lifo,
    /// Lowest intermediate balance: traced funds stay in the address as long as its balance
    /// allows; a payment carries what takes the balance below the traced amount held.
    Libr,
    /// Every payment made while traced funds are held is fully traced: an upper bound, whose
    /// total can exceed the traced amount.
    Poison,
}

impl AllocationRule {
    pub fn as_str(self) -> &'static str {
        match self {
            AllocationRule::ProRata => "pro-rata",
            AllocationRule::Fifo => "fifo",
            AllocationRule::Lifo => "lifo",
            AllocationRule::Libr => "libr",
            AllocationRule::Poison => "poison",
        }
    }

    /// Whether the rule's traced amounts always add up to the traced inflows.
    pub fn conserves(self) -> bool {
        self != AllocationRule::Poison
    }
}

/// One movement in an address's history of one asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Funds received; `colour` marks a traced inflow.
    In { amount: u128, colour: Option<usize> },
    /// Funds paid out (a transfer or a fee).
    Out { amount: u128 },
}

/// The result of replaying a history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allocation {
    /// Per event (same index): the traced parts of an outflow by colour (empty for inflows
    /// and for outflows that carried no traced funds).
    pub parts: Vec<Vec<(usize, u128)>>,
    /// Per event: whether the address also held untraced funds when this outflow left, so
    /// its traced part is an allocation under the rule, not an on-chain fact.
    pub mixed: Vec<bool>,
    /// Traced funds still held after the last event, by colour.
    pub end: Vec<(usize, u128)>,
    /// Whether what is still held at the end is an allocation (other funds are held too, or
    /// under Poison other funds were counted as traced).
    pub end_mixed: bool,
    /// Funds the outflows needed that the history did not show coming in (the balance would
    /// have gone below zero: rewards, withdrawals or other credits that are not transfers).
    /// Counted as untraced funds added just before the outflow that needed them.
    pub shortfall: u128,
}

impl Allocation {
    /// Traced total of event `i`.
    pub fn traced(&self, i: usize) -> u128 {
        self.parts[i].iter().map(|(_, a)| a).sum()
    }
}

/// Replay `events` (in chain order) with `colours` traced inflow colours under `rule`.
pub fn allocate(events: &[Event], colours: usize, rule: AllocationRule) -> Allocation {
    match rule {
        AllocationRule::ProRata => pro_rata(events, colours, false),
        AllocationRule::Poison => pro_rata(events, colours, true),
        AllocationRule::Fifo => lots(events, colours, false),
        AllocationRule::Lifo => lots(events, colours, true),
        AllocationRule::Libr => libr(events, colours),
    }
}

fn nonzero(v: &[u128]) -> Vec<(usize, u128)> {
    v.iter()
        .enumerate()
        .filter(|(_, a)| **a > 0)
        .map(|(c, a)| (c, *a))
        .collect()
}

/// Split `amount` over `parts` in proportion to their weights (exact, rounding down; the
/// remainder goes to the largest part, then to the next while a part would exceed its
/// weight). `amount` must not exceed the total weight.
pub fn split(amount: u128, weights: &[u128]) -> Vec<u128> {
    let total: u128 = weights.iter().sum();
    if total == 0 {
        return vec![0; weights.len()];
    }
    let mut out: Vec<u128> = weights.iter().map(|w| mul_div(amount, *w, total)).collect();
    let mut rest = amount - out.iter().sum::<u128>();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|a, b| weights[*b].cmp(&weights[*a]).then(a.cmp(b)));
    for i in order {
        if rest == 0 {
            break;
        }
        let room = weights[i] - out[i];
        let give = rest.min(room);
        out[i] += give;
        rest -= give;
    }
    out
}

/// Split `amount` in proportion to `weights` (which may be in another unit, e.g. a swapped
/// asset): exact, rounding down, the remainder to the largest weight. Weights of zero get
/// nothing; all-zero weights give everything to the first part.
pub fn apportion(amount: u128, weights: &[u128]) -> Vec<u128> {
    let total: u128 = weights.iter().sum();
    let mut out = vec![0u128; weights.len()];
    if weights.is_empty() {
        return out;
    }
    if total == 0 {
        out[0] = amount;
        return out;
    }
    for (o, w) in out.iter_mut().zip(weights) {
        *o = mul_div(amount, *w, total);
    }
    let rest = amount - out.iter().sum::<u128>();
    let largest = (0..weights.len())
        .max_by(|a, b| weights[*a].cmp(&weights[*b]).then(b.cmp(a)))
        .unwrap_or(0);
    out[largest] += rest;
    out
}

fn pro_rata(events: &[Event], colours: usize, poison: bool) -> Allocation {
    let mut bal = vec![0u128; colours];
    let mut untraced = 0u128;
    // Poison: other funds have been counted as traced, so traced amounts from then on are
    // upper bounds, not facts.
    let mut absorbed = false;
    let mut a = Allocation {
        parts: vec![Vec::new(); events.len()],
        mixed: vec![false; events.len()],
        ..Default::default()
    };
    for (i, e) in events.iter().enumerate() {
        match *e {
            Event::In { amount, colour } => match colour {
                Some(c) => {
                    bal[c] += amount;
                    if poison {
                        // Everything the wallet holds counts as traced from now on.
                        absorbed |= untraced > 0;
                        bal[c] += std::mem::take(&mut untraced);
                    }
                }
                None if poison && bal.iter().any(|b| *b > 0) => {
                    let c = (0..colours).max_by_key(|c| bal[*c]).unwrap_or(0);
                    bal[c] += amount;
                    absorbed |= amount > 0;
                }
                None => untraced += amount,
            },
            Event::Out { amount } => {
                let held: u128 = bal.iter().sum::<u128>() + untraced;
                if amount > held {
                    a.shortfall += amount - held;
                    untraced += amount - held;
                }
                let traced = bal.iter().any(|b| *b > 0);
                a.mixed[i] = traced && (untraced > 0 || absorbed);
                let mut weights = bal.clone();
                weights.push(untraced);
                let take = split(amount, &weights);
                for c in 0..colours {
                    bal[c] -= take[c];
                }
                untraced -= take[colours];
                a.parts[i] = nonzero(&take[..colours]);
            }
        }
    }
    a.end = nonzero(&bal);
    a.end_mixed = !a.end.is_empty() && (untraced > 0 || absorbed);
    a
}

fn lots(events: &[Event], colours: usize, last_first: bool) -> Allocation {
    use std::collections::VecDeque;
    let mut q: VecDeque<(Option<usize>, u128)> = VecDeque::new();
    let mut a = Allocation {
        parts: vec![Vec::new(); events.len()],
        mixed: vec![false; events.len()],
        ..Default::default()
    };
    for (i, e) in events.iter().enumerate() {
        match *e {
            Event::In { amount, colour } => {
                if amount > 0 {
                    q.push_back((colour, amount));
                }
            }
            Event::Out { amount } => {
                let held: u128 = q.iter().map(|(_, v)| v).sum();
                if amount > held {
                    // Missing credits are the oldest funds (they came before what is known).
                    a.shortfall += amount - held;
                    q.push_front((None, amount - held));
                }
                a.mixed[i] = q.iter().any(|(c, v)| c.is_none() && *v > 0)
                    && q.iter().any(|(c, v)| c.is_some() && *v > 0);
                let mut take = vec![0u128; colours];
                let mut left = amount;
                while left > 0 {
                    let lot = if last_first {
                        q.back_mut()
                    } else {
                        q.front_mut()
                    };
                    let Some((colour, value)) = lot else { break };
                    let t = left.min(*value);
                    *value -= t;
                    left -= t;
                    if let Some(c) = *colour {
                        take[c] += t;
                    }
                    if *value == 0 {
                        if last_first {
                            q.pop_back();
                        } else {
                            q.pop_front();
                        }
                    }
                }
                a.parts[i] = nonzero(&take);
            }
        }
    }
    let mut end = vec![0u128; colours];
    let mut other = false;
    for (c, v) in q {
        match c {
            Some(c) => end[c] += v,
            None => other |= v > 0,
        }
    }
    a.end = nonzero(&end);
    a.end_mixed = !a.end.is_empty() && other;
    a
}

fn libr(events: &[Event], colours: usize) -> Allocation {
    let mut taint = vec![0u128; colours];
    let mut balance = 0u128;
    let mut a = Allocation {
        parts: vec![Vec::new(); events.len()],
        mixed: vec![false; events.len()],
        ..Default::default()
    };
    for (i, e) in events.iter().enumerate() {
        match *e {
            Event::In { amount, colour } => {
                balance += amount;
                if let Some(c) = colour {
                    taint[c] += amount;
                }
            }
            Event::Out { amount } => {
                if amount > balance {
                    a.shortfall += amount - balance;
                    balance = amount;
                }
                let held: u128 = taint.iter().sum();
                a.mixed[i] = balance > held && held > 0;
                balance -= amount;
                if held > balance {
                    let take = split(held - balance, &taint);
                    for c in 0..colours {
                        taint[c] -= take[c];
                    }
                    a.parts[i] = nonzero(&take);
                }
            }
        }
    }
    a.end = nonzero(&taint);
    a.end_mixed = !a.end.is_empty() && balance > taint.iter().sum::<u128>();
    a
}

/// One movement for [`lower_bounds`]: an inflow split into funds known to be traced whatever
/// the rule (`sure`) and any other funds, or an outflow (a transfer or a fee).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    In { sure: u128, other: u128 },
    Out { amount: u128 },
}

/// The rule-independent lower bound (TRACING.md §5): for every outflow, how much of it must
/// have been sure funds whatever the allocation rule, and (last element) how much of what is
/// still held must be. An outflow can carry other funds only up to what the address could
/// hold of them at that moment; that is most when every earlier outflow took the sure funds
/// first, so the bound is the outflow minus the other funds held on that path. A few units of
/// dust from a stranger therefore lower the bound by those units only, while every rule's
/// amount is an allocation. Credits the history lacks count as other funds (as in
/// [`allocate`]). Returns one entry per event (0 for inflows) plus the end.
pub fn lower_bounds(events: &[Bound]) -> Vec<u128> {
    let (mut sure, mut other) = (0u128, 0u128);
    let mut out = Vec::with_capacity(events.len() + 1);
    for e in events {
        match *e {
            Bound::In { sure: s, other: o } => {
                sure += s;
                other += o;
                out.push(0);
            }
            Bound::Out { amount } => {
                if amount > sure + other {
                    other += amount - sure - other;
                }
                out.push(amount.saturating_sub(other));
                let from_sure = sure.min(amount);
                sure -= from_sure;
                other -= amount - from_sure;
            }
        }
    }
    out.push(sure);
    out
}

/// `a * b / c` rounded down, exact for all `u128` inputs (`c > 0`, result fits `u128` when
/// `a <= c` or `b <= c`).
pub fn mul_div(a: u128, b: u128, c: u128) -> u128 {
    assert!(c > 0, "division by zero");
    if let Some(p) = a.checked_mul(b) {
        return p / c;
    }
    // 256-bit product as (hi, lo), then long division by `c`.
    let (hi, lo) = mul_wide(a, b);
    div_wide(hi, lo, c)
}

fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const MASK: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & MASK);
    let (b1, b0) = (b >> 64, b & MASK);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & MASK) + (p10 & MASK);
    let lo = (p00 & MASK) | (mid << 64);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    (hi, lo)
}

fn div_wide(hi: u128, lo: u128, d: u128) -> u128 {
    // Bit-by-bit long division of the 256-bit number by `d`; the quotient fits u128 for the
    // callers' inputs.
    let mut rem: u128 = 0;
    let mut q: u128 = 0;
    for i in (0..256).rev() {
        let bit = if i >= 128 {
            (hi >> (i - 128)) & 1
        } else {
            (lo >> i) & 1
        };
        // rem = rem * 2 + bit, keeping track of the overflow bit.
        let carry = rem >> 127;
        rem = (rem << 1) | bit;
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            if i < 128 {
                q |= 1 << i;
            }
        }
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;
    use AllocationRule::*;
    use Event::{In, Out};

    fn tin(amount: u128, c: usize) -> Event {
        In {
            amount,
            colour: Some(c),
        }
    }
    fn uin(amount: u128) -> Event {
        In {
            amount,
            colour: None,
        }
    }
    fn out(amount: u128) -> Event {
        Out { amount }
    }

    /// Traced parts of every outflow plus what is left equal the traced inflows.
    fn conserved(events: &[Event], colours: usize, rule: AllocationRule) -> Allocation {
        let a = allocate(events, colours, rule);
        let traced_in: u128 = events
            .iter()
            .map(|e| match e {
                In {
                    amount,
                    colour: Some(_),
                } => *amount,
                _ => 0,
            })
            .sum();
        let out: u128 = (0..events.len()).map(|i| a.traced(i)).sum();
        let left: u128 = a.end.iter().map(|(_, v)| v).sum();
        assert_eq!(out + left, traced_in, "{rule:?}: {a:?}");
        // No outflow carries more traced funds than it moved.
        for (i, e) in events.iter().enumerate() {
            if let Out { amount } = e {
                assert!(a.traced(i) <= *amount);
            }
        }
        a
    }

    #[test]
    fn only_traced_funds_move_as_facts() {
        let ev = [tin(100, 0), out(60), out(40)];
        for rule in [ProRata, Fifo, Lifo, Libr] {
            let a = conserved(&ev, 1, rule);
            assert_eq!(a.parts[1], vec![(0, 60)]);
            assert_eq!(a.parts[2], vec![(0, 40)]);
            assert!(!a.mixed[1] && !a.mixed[2]);
        }
    }

    #[test]
    fn rules_differ_when_the_wallet_holds_other_funds() {
        // 100 untraced, then 100 traced, then pay 50, then pay 150.
        let ev = [uin(100), tin(100, 0), out(50), out(150)];
        let pr = conserved(&ev, 1, ProRata);
        assert_eq!((pr.traced(2), pr.traced(3)), (25, 75));
        assert!(pr.mixed[2]);
        let fifo = conserved(&ev, 1, Fifo);
        assert_eq!((fifo.traced(2), fifo.traced(3)), (0, 100));
        let lifo = conserved(&ev, 1, Lifo);
        assert_eq!((lifo.traced(2), lifo.traced(3)), (50, 50));
        // LIBR: balance 200 → 150 (traced 100 stays) → 0 (all 100 leave).
        let libr = conserved(&ev, 1, Libr);
        assert_eq!((libr.traced(2), libr.traced(3)), (0, 100));
        // Poison: both payments fully traced (an upper bound: 200 > 100), so never facts.
        let p = allocate(&ev, 1, Poison);
        assert_eq!((p.traced(2), p.traced(3)), (50, 150));
        assert!(p.mixed[2] && p.mixed[3], "{p:?}");
        // Untraced funds after the traced ones are absorbed too: what is held is not a fact.
        let p = allocate(&[tin(100, 0), uin(5), out(50)], 1, Poison);
        assert!(p.mixed[2] && p.end_mixed, "{p:?}");
        // Nothing else ever arrived: Poison is exact.
        let p = allocate(&[tin(100, 0), out(50)], 1, Poison);
        assert!(!p.mixed[1] && !p.end_mixed, "{p:?}");
    }

    #[test]
    fn libr_keeps_traced_funds_until_the_balance_drops_below_them() {
        // Traced 100 on top of 50 untraced; pay 30 (balance 120 ≥ 100), then 70 (balance
        // 50 < 100: 50 traced leaves), then receive 1,000 untraced, pay 1,000 (balance 50 =
        // traced held, nothing more leaves), then pay 50 (the rest).
        let ev = [
            uin(50),
            tin(100, 0),
            out(30),
            out(70),
            uin(1_000),
            out(1_000),
            out(50),
        ];
        let a = conserved(&ev, 1, Libr);
        let t: Vec<u128> = (0..ev.len()).map(|i| a.traced(i)).collect();
        assert_eq!(t, vec![0, 0, 0, 50, 0, 0, 50]);
    }

    #[test]
    fn colours_are_kept_apart() {
        let ev = [tin(100, 0), uin(100), tin(200, 1), out(200)];
        let a = conserved(&ev, 2, ProRata);
        // Balance 400: colour 0 holds 1/4, colour 1 half, untraced 1/4.
        assert_eq!(a.parts[3], vec![(0, 50), (1, 100)]);
        let f = conserved(&ev, 2, Fifo);
        assert_eq!(f.parts[3], vec![(0, 100)]);
        let l = conserved(&ev, 2, Lifo);
        assert_eq!(l.parts[3], vec![(1, 200)]);
    }

    #[test]
    fn rounding_never_loses_or_invents_units() {
        // 1 traced unit and 2 untraced, paid out one unit at a time.
        let ev = [tin(1, 0), uin(2), out(1), out(1), out(1)];
        let a = conserved(&ev, 1, ProRata);
        assert_eq!((0..5).map(|i| a.traced(i)).sum::<u128>(), 1);
        // Odd splits.
        let ev = [tin(7, 0), tin(5, 1), uin(11), out(13), out(10)];
        conserved(&ev, 2, ProRata);
    }

    #[test]
    fn missing_credits_are_untraced_and_reported() {
        // Pays 150 having received only 100 traced: 50 came from somewhere not in the history.
        let ev = [tin(100, 0), out(150)];
        let a = conserved(&ev, 1, ProRata);
        assert_eq!(a.shortfall, 50);
        assert_eq!(a.traced(1), 100);
        let f = conserved(&ev, 1, Fifo);
        assert_eq!((f.shortfall, f.traced(1)), (50, 100));
    }

    #[test]
    fn wei_sized_amounts_are_exact() {
        // 10 million ETH in wei against a 1-wei payment and a near-total payment.
        let big: u128 = 10_000_000 * 10u128.pow(18);
        let ev = [tin(big, 0), uin(big / 3), out(big - 1), out(1)];
        let a = conserved(&ev, 1, ProRata);
        assert!(a.traced(2) > 0);
        assert_eq!(mul_div(u128::MAX, u128::MAX, u128::MAX), u128::MAX);
        assert_eq!(mul_div(u128::MAX, 3, 6), u128::MAX / 2);
        assert_eq!(mul_div(big, big - 7, big), big - 7);
    }

    #[test]
    fn apportion_works_across_units() {
        // 1,000,000 seed units over parts weighing 3 and 1 (another asset's units).
        assert_eq!(apportion(1_000_000, &[3, 1]), vec![750_000, 250_000]);
        assert_eq!(apportion(10, &[1, 1, 1]), vec![4, 3, 3]);
        assert_eq!(apportion(7, &[0, 0]), vec![7, 0]);
        assert_eq!(apportion(5, &[0, 2]), vec![0, 5]);
    }

    #[test]
    fn lower_bounds_ignore_dust_but_not_real_funds() {
        use Bound::{In as BIn, Out as BOut};
        // 100 traced, then 1 unit of dust, then the whole 101 paid out: at least 100 of it
        // is traced whatever the rule.
        let b = lower_bounds(&[
            BIn {
                sure: 100,
                other: 0,
            },
            BIn { sure: 0, other: 1 },
            BOut { amount: 101 },
        ]);
        assert_eq!(b, vec![0, 0, 100, 0]);
        // 100 other funds first: a payment of 50 may be all other funds; of 150, 50 is sure.
        let b = lower_bounds(&[
            BIn {
                sure: 0,
                other: 100,
            },
            BIn {
                sure: 100,
                other: 0,
            },
            BOut { amount: 50 },
            BOut { amount: 150 },
        ]);
        assert_eq!(b, vec![0, 0, 0, 50, 0]);
        // Nothing paid: what is held is sure up to the sure inflows.
        let b = lower_bounds(&[BIn { sure: 70, other: 5 }, BOut { amount: 10 }]);
        assert_eq!(b, vec![0, 5, 60]);
        // A payment beyond what the history shows: the missing credit is other funds.
        let b = lower_bounds(&[BIn { sure: 10, other: 0 }, BOut { amount: 25 }]);
        assert_eq!(b, vec![0, 10, 0]);
    }

    /// Every rule's traced amount is at least the bound, on random histories.
    #[test]
    fn every_rule_is_at_least_the_lower_bound() {
        let mut x: u64 = 0x1234_5678_9ABC_DEF1;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..2_000 {
            let mut ev = Vec::new();
            let mut bounds = Vec::new();
            for _ in 0..(1 + next(12)) {
                match next(3) {
                    0 => {
                        let a = 1 + next(1_000) as u128;
                        ev.push(tin(a, 0));
                        bounds.push(Bound::In { sure: a, other: 0 });
                    }
                    1 => {
                        let a = 1 + next(30) as u128;
                        ev.push(uin(a));
                        bounds.push(Bound::In { sure: 0, other: a });
                    }
                    _ => {
                        let a = 1 + next(1_000) as u128;
                        ev.push(out(a));
                        bounds.push(Bound::Out { amount: a });
                    }
                }
            }
            let lb = lower_bounds(&bounds);
            for rule in [ProRata, Fifo, Lifo, Libr, Poison] {
                let a = allocate(&ev, 1, rule);
                for (i, e) in ev.iter().enumerate() {
                    if let Out { .. } = e {
                        assert!(a.traced(i) >= lb[i], "{rule:?} {ev:?} {lb:?} {a:?}");
                    }
                }
                let held: u128 = a.end.iter().map(|(_, v)| v).sum();
                assert!(held >= lb[ev.len()], "{rule:?} end {ev:?} {lb:?} {a:?}");
            }
        }
    }

    #[test]
    fn split_follows_weights_and_conserves() {
        assert_eq!(split(10, &[10, 10, 10]), vec![4, 3, 3]);
        assert_eq!(split(3, &[0, 5]), vec![0, 3]);
        assert_eq!(split(0, &[2, 2]), vec![0, 0]);
        let s = split(999, &[1_000, 1, 1]);
        assert_eq!(s.iter().sum::<u128>(), 999);
        assert!(s[0] <= 1_000 && s[1] <= 1 && s[2] <= 1);
    }
}
