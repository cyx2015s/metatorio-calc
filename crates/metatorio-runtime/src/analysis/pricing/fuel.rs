//! Quote a new burner together with a real fuel route. A price for D
//! alone proves neither the grade nor a neutral import.
use super::*;
use metatorio_production::BalanceModel;
use metatorio_solver::AIndexMap;
use std::collections::HashSet;

impl FuelPrice {
    pub(super) fn accepts<K: Key>(&self, d: &K) -> bool {
        d.location() == self.supply.location.as_ref()
            && (self.supply.flow == *d.flow() || self.supply.flow.supplies_burner(d.flow()))
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Bid {
    Price(f64),
    Unavailable,
    Unknown,
}

impl Bid {
    fn priced(price: Option<f64>) -> Self {
        price
            .filter(|p| p.is_finite())
            .map_or(Self::Unknown, Self::Price)
    }

    fn cheapest(self, other: Self) -> Self {
        use Bid::*;
        match (self, other) {
            (Unavailable, p) | (p, Unavailable) => p,
            (Price(a), Price(b)) => Price(a.min(b)),
            // An unpriced seller might undercut a known offer.
            _ => Unknown,
        }
    }
}

/// An idle converter may have zero reduced cost even though nothing can
/// feed it. Test direct impossibility for every idle item in a single pass,
/// skipped entirely when purchases/exports already witness these sides.
/// This is a local dual quote, not a reachability proof for whole cycles.
fn missing_sides<'a, K: Key>(
    problem: &'a BalanceModel<K, ExpandedVarId>,
    converters: &[(&ExpandedVarId, f64)],
) -> Result<HashSet<(&'a K, bool)>, RuntimeError> {
    let mut needed = HashSet::new();
    for &(id, amount) in converters {
        if amount > 0. {
            continue;
        }
        for (key, &rate) in &problem.flows[id].coefficients {
            if matches!(key.flow(), DualVar::Item(_))
                && ((rate < 0. && problem.strict_source && !problem.sources.contains_key(key))
                    || (rate > 0. && problem.strict_sink && !problem.sinks.contains_key(key)))
            {
                needed.insert((key, rate < 0.));
            }
        }
    }
    for (i, spec) in problem.flows.values().enumerate() {
        if needed.is_empty() {
            break;
        }
        if i.is_multiple_of(4096) {
            check_solve_cancelled()?;
        }
        for (key, &rate) in &spec.coefficients {
            if rate != 0. && matches!(key.flow(), DualVar::Item(_)) {
                needed.remove(&(key, rate > 0.));
            }
        }
    }
    Ok(needed)
}

/// One offer per (location, categories, ash, multiplier), frozen once
/// rather than rescanned per recipe or page. Keep the original sparse IDs.
pub(super) fn offers<K: Key>(
    problem: &BalanceModel<K, ExpandedVarId>,
    producers: &[(ExpandedVarId, f64)],
    s: &Sensitivity<K, ExpandedVarId>,
    budgets: &[(f64, Evaluator<'_>)],
    converters: &[(&ExpandedVarId, f64)],
) -> Result<Vec<FuelPrice>, RuntimeError> {
    let grades: HashMap<_, _> = producers.iter().map(|(r, m)| (r, *m)).collect();
    let mut prices = AIndexMap::default();
    let mut bid = |key: &K, multiplier: f64, value: Bid| {
        let old = prices
            .entry((key.resource(), multiplier.to_bits()))
            .or_insert(value);
        *old = old.cheapest(value);
    };
    let fuel = |k: &K| {
        matches!(
            k.flow(),
            DualVar::ItemFuel { .. } | DualVar::ItemFuelSupply { .. }
        )
    };
    for (key, &cost) in &problem.sources {
        if fuel(key) {
            let mut value = CompensatedSum::default();
            value.add(cost);
            for (price, evaluator) in budgets {
                value.add(-price * evaluator.supply(key, cost));
            }
            bid(key, 1., Bid::priced(Some(value.value())));
        }
    }
    let mut missing = missing_sides(problem, converters)?;
    let mut ambiguous = HashSet::new();
    for t in &problem.target {
        let unique = t
            .coefficients
            .values()
            .filter(|&&x| x != 0.)
            .take(2)
            .count()
            == 1;
        for (key, &c) in &t.coefficients {
            let imported =
                t.constant != 0. && c.is_sign_positive() != t.constant.is_sign_positive();
            if c == 0. || !unique {
                // A mixed target alone does not prove a direction.
                if fuel(key) {
                    bid(key, 1., Bid::Unknown);
                } else {
                    ambiguous.insert(key);
                }
            } else if t.constant != 0. {
                missing.remove(&(key, imported));
                if fuel(key) && imported {
                    bid(key, 1., Bid::priced(s.prices.get(key).copied()));
                }
            }
        }
    }
    for &(id, _) in converters {
        let spec = &problem.flows[id];
        let Some((supply, &watts)) = spec
            .coefficients
            .iter()
            .find(|(k, v)| **v > 0. && matches!(k.flow(), DualVar::ItemFuelSupply { .. }))
        else {
            continue;
        };
        // A dormant converter can be more expensive than the category.
        // Add back the public and metered outputs to its reduced cost;
        // this retains the actual input, ash credit and budget charges.
        let mut value = s.reduced[id];
        let mut unknown = false;
        let mut blocked = false;
        for (key, &rate) in &spec.coefficients {
            if key == supply || key.flow().internal() {
                if let Some(price) = s.prices.get(key) {
                    value += rate * price;
                } else {
                    unknown = true;
                }
            } else if missing.contains(&(key, rate < 0.)) {
                if ambiguous.contains(key) {
                    unknown = true;
                } else {
                    blocked = true;
                }
            } else if !s.prices.contains_key(key) && !crate::solve::unconstrained_flow(key.flow()) {
                unknown = true;
            }
        }
        let offer = if blocked {
            Bid::Unavailable
        } else if unknown {
            Bid::Unknown
        } else {
            Bid::priced(Some(value / watts))
        };
        bid(supply, grades.get(id).copied().unwrap_or(1.), offer);
    }
    Ok(prices
        .into_iter()
        .map(|((supply, m), per_watt)| FuelPrice {
            supply,
            multiplier: f64::from_bits(m),
            per_watt,
        })
        .collect())
}
