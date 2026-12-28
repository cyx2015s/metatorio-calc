//! Exact allocation for anonymous solid burners. A public category is not a
//! fuel identity. The old S -> D compatibility bridge is still correct for
//! neutral joules and for explicit abstract imports. Two additional equalities
//! track the non-neutral part of S and the physical loads attached to D.
//!
//! Per MW, a fuel assignment contributes -S + D, consumes one metered MW,
//! serves one load and emits m * k. A neutral assignment serves the same load
//! and emits k. The two equalities prevent an anonymous purchase from borrowing
//! a favorable multiplier or a real fuel from losing an unfavorable one.
//! One row per (site, categories, ash, emissions vector), not per machine ×
//! item × quality. Each real activity retains its cost, identity and energy.
use super::{FuelDraw, MechanicId, RuntimeError};
use crate::analysis::metrics::Key;
use metatorio_core::{DualVar, Mechanic};
use metatorio_data::{FusionReactorComponent, ItemComponent, store::PrototypeStore};
use metatorio_production::{BalanceModel, FlowSpec, ProductionSolution};
use metatorio_solver::{AIndexMap, IndexKey, Sparse as Flow};
use std::collections::HashMap;

pub(crate) const MW: f64 = 1_000_000.;

/// A fusion reactor is the one solid burner with an independent electric
/// source. Its fixed part must survive both scaling and exact cancellation.
pub(crate) fn electric_emissions(
    store: &PrototypeStore,
    row: &Mechanic,
) -> Option<Vec<(String, f64)>> {
    let Mechanic::FusionReactor(m) = row else {
        return None;
    };
    let fixed = &store
        .entity(&m.reactor.id)?
        .component::<FusionReactorComponent>()?
        .energy_source
        .emissions_per_minute;
    (!fixed.is_empty()).then(|| {
        fixed
            .iter()
            .map(|(name, v)| (name.clone(), v / 60.))
            .collect()
    })
}

pub(crate) fn adjusted_emissions(nominal: f64, electric: f64, multiplier: f64) -> f64 {
    if multiplier == 1. {
        nominal
    } else {
        (nominal - electric) * multiplier + electric
    }
}

/// Per MW, keyed by exact f64 bits so distinct physical vectors never
/// coalesce. The load witness uses the same rates as the LP.
pub(crate) fn emission_rates<K: Key>(
    flow: &Flow<K>,
    demand: &K,
    electric: &[(String, f64)],
    mw: f64,
) -> Vec<(K, u64, u64)> {
    let mut rates = Vec::new();
    for (key, &value) in flow {
        if let DualVar::Pollution { name } = key.flow() {
            let fixed = electric
                .iter()
                .find(|(n, _)| n == name)
                .map_or(0., |(_, v)| *v);
            rates.push((key.clone(), (value / mw).to_bits(), (fixed / mw).to_bits()));
        }
    }
    // Opposing electric and burner terms can cancel exactly in the
    // sparse expansion. A different fuel breaks that cancellation.
    for (name, value) in electric {
        let key = demand.at_site(DualVar::Pollution { name: name.clone() });
        if *value != 0. && !flow.contains_key(&key) {
            rates.push((key, 0f64.to_bits(), (value / mw).to_bits()));
        }
    }
    rates
}

/// Only inspect the two kinds of rows with metadata not already present in
/// the expansion. In particular, don't revisit the catalog per recipe.
pub(crate) struct Inputs<R> {
    suppliers: Vec<(R, f64)>,
    electric: HashMap<R, Vec<(String, f64)>>,
}

impl<R> Default for Inputs<R> {
    fn default() -> Self {
        Self {
            suppliers: Vec::new(),
            electric: HashMap::new(),
        }
    }
}

impl<R: IndexKey + Copy> Inputs<R> {
    pub fn note(&mut self, store: &PrototypeStore, id: R, row: &Mechanic) {
        match row {
            Mechanic::ItemFuel(f) => {
                if let Some(item) = store
                    .item(&f.item.id)
                    .and_then(|r| r.component::<ItemComponent>())
                    && item.fuel_emissions_multiplier != 1.
                {
                    self.suppliers.push((id, item.fuel_emissions_multiplier));
                }
            }
            Mechanic::FusionReactor(_) => {
                if let Some(fixed) = electric_emissions(store, row) {
                    self.electric.insert(id, fixed);
                }
            }
            _ => {}
        }
    }

    pub fn lower<K: Key>(
        self,
        problem: &mut BalanceModel<K, R>,
        mut next: impl FnMut() -> R,
    ) -> Result<Routing<K, R>, RuntimeError> {
        let mut result = Routing::default();
        if self.suppliers.is_empty() {
            return Ok(result);
        }
        let mut serial = 0;
        let mut internal = |site: &K| {
            serial += 1;
            site.at_site(DualVar::Internal(serial))
        };
        // Distinct quality or fuel rows may share exactly the same supply
        // key and multiplier. Keep the original rows for physical replay.
        let mut supplies = AIndexMap::<(K, u64), Vec<(R, f64)>>::default();
        result.producers = self.suppliers;
        for &(id, multiplier) in &result.producers {
            let Some((s, &power)) = problem.flows[&id]
                .coefficients
                .iter()
                .find(|(k, v)| matches!(k.flow(), DualVar::ItemFuelSupply { .. }) && **v > 0.)
            else {
                continue;
            };
            if !multiplier.is_finite() || !power.is_finite() {
                return Err(RuntimeError::InvalidValue(
                    "物品燃料的能量或排放倍率无效".into(),
                ));
            }
            supplies
                .entry((s.clone(), multiplier.to_bits()))
                .or_default()
                .push((id, power / MW));
        }
        if supplies.is_empty() {
            return Ok(result);
        }

        let mut loads = AIndexMap::<Load<K>, Vec<(R, f64)>>::default();
        for (i, (&id, spec)) in problem.flows.iter().enumerate() {
            if i.is_multiple_of(4096) {
                super::check_solve_cancelled()?;
            }
            let Some((d, &power)) = spec
                .coefficients
                .iter()
                .find(|(k, v)| matches!(k.flow(), DualVar::ItemFuel { .. }) && **v < 0.)
            else {
                continue;
            };
            if !supplies.keys().any(|(s, _)| accepts(s, d)) {
                continue;
            }
            let mw = -power / MW;
            let fixed = self.electric.get(&id).map_or(&[][..], Vec::as_slice);
            let rates = emission_rates(&spec.coefficients, d, fixed, mw);
            let key = Load {
                demand: d.clone(),
                rates,
            };
            loads.entry(key).or_default().push((id, mw));
        }
        // A zero-emission machine may also accept a metered fuel. Include
        // its other non-neutral suppliers in the same pool, so that physical
        // replay cannot silently exchange two overlapping categories.
        let mut selected = metatorio_solver::AIndexSet::default();
        loop {
            let size = selected.len();
            for load in loads.keys() {
                if load.sensitive() || selected.iter().any(|s| accepts(s, &load.demand)) {
                    for (s, _) in supplies.keys() {
                        if accepts(s, &load.demand) {
                            selected.insert(s.clone());
                        }
                    }
                }
            }
            if selected.len() == size {
                break;
            }
        }
        if selected.is_empty() {
            return Ok(result);
        }
        let mut grades = Vec::new();
        for ((s, m), lots) in supplies {
            if !selected.contains(&s) {
                continue;
            }
            let private = internal(&s);
            for &(id, mw) in &lots {
                problem
                    .flows
                    .get_mut(&id)
                    .unwrap()
                    .coefficients
                    .insert(private.clone(), mw);
            }
            grades.push((s, f64::from_bits(m), private));
            result.supplies.push(lots);
        }

        for (load, rows) in loads {
            if !grades.iter().any(|(s, _, _)| accepts(s, &load.demand)) {
                continue;
            }
            let slot = internal(&load.demand);
            for &(id, mw) in &rows {
                let spec = &mut problem.flows.get_mut(&id).unwrap().coefficients;
                spec.retain(|k, _| !matches!(k.flow(), DualVar::Pollution { .. }));
                spec.insert(slot.clone(), -mw);
            }
            let mut make = |fuel: Option<&(K, f64, K)>| {
                let mut flow = Flow::default();
                flow.insert(slot.clone(), 1.);
                let mut multiplier = 1.;
                if let Some((s, m, private)) = fuel {
                    flow.insert(s.clone(), -MW);
                    flow.insert(load.demand.clone(), MW);
                    flow.insert(private.clone(), -1.);
                    multiplier = *m;
                }
                for (k, nominal, electric) in &load.rates {
                    let base = f64::from_bits(*nominal);
                    let fixed = f64::from_bits(*electric);
                    let value = adjusted_emissions(base, fixed, multiplier);
                    if !value.is_finite() {
                        return Err(RuntimeError::InvalidValue(
                            "无法换算物品燃料的单位排放".into(),
                        ));
                    }
                    if value != 0. {
                        flow.insert(k.clone(), value);
                    }
                }
                let id = next();
                let replaced = problem.flows.insert(
                    id,
                    FlowSpec {
                        coefficients: flow,
                        cost: 0.,
                        fixed: None,
                    },
                );
                assert!(replaced.is_none());
                Ok(id)
            };
            result.neutral.insert(slot.clone(), make(None)?);
            for (source, grade) in grades.iter().enumerate() {
                if accepts(&grade.0, &load.demand) {
                    let assignment = make(Some(grade))?;
                    result.draws.push((assignment, source, result.loads.len()));
                }
            }
            result.rates.push(
                load.rates
                    .into_iter()
                    .map(|(k, p, e)| {
                        let DualVar::Pollution { name } = k.flow() else {
                            unreachable!()
                        };
                        (name.clone(), f64::from_bits(p), f64::from_bits(e))
                    })
                    .collect(),
            );
            result.loads.push(rows);
        }

        // When S itself is owned by a target, its unburnt surplus may
        // still pass through a legal S -> D bridge and leave on an ordinary
        // non-spent D. Keep one such witness per supply. Adding a positive
        // D coefficient to the discard would let it feed a second burner.
        let owned = |k: &K| {
            problem
                .target
                .iter()
                .any(|t| t.coefficients.contains_key(k))
        };
        let mut surplus = Vec::new();
        if !problem.strict_sink {
            for (s, _, private) in &grades {
                if s.flow().requires_energy_use() || !owned(s) {
                    continue;
                }
                if let Some(d) = problem
                    .flows
                    .values()
                    .flat_map(|v| v.coefficients.keys())
                    .chain(problem.sources.keys())
                    .find(|d| accepts(s, d) && !d.flow().requires_energy_use() && !owned(d))
                {
                    surplus.push((s.clone(), private.clone(), d.clone()));
                }
            }
        }
        let mut emit = |flow: Flow<K>| {
            let id = next();
            let replaced = problem.flows.insert(
                id,
                FlowSpec {
                    coefficients: flow,
                    cost: 0.,
                    fixed: None,
                },
            );
            assert!(replaced.is_none());
            id
        };
        for (s, private, d) in surplus {
            let flow = [(s, -MW), (private, -1.)].into_iter().collect();
            result.vent.push((emit(flow), d));
        }
        // A target can also consume energy directly without burning it.
        // Such terminals have no emissions. Their shared capacity is the
        // signed net export, never an unrestricted change of fuel identity.
        let mut destinations = metatorio_solver::AIndexSet::default();
        for (s, _, _) in &grades {
            destinations.insert(s.clone());
        }
        for target in &problem.target {
            for key in target.coefficients.keys() {
                if grades.iter().any(|(s, _, _)| accepts(s, key)) {
                    destinations.insert(key.clone());
                }
            }
        }
        for dest in destinations {
            let exact = dest.flow().requires_energy_use() || problem.strict_sink;
            let mut mentioned = false;
            let mut exporting = None;
            for t in &problem.target {
                if let Some(&c) = t.coefficients.get(&dest) {
                    mentioned = true;
                    if c != 0. && t.coefficients.values().filter(|&&v| v != 0.).count() == 1 {
                        exporting = Some(
                            t.constant != 0.
                                && t.constant.is_sign_positive() == c.is_sign_positive(),
                        );
                        break;
                    }
                }
            }
            if (!mentioned && exact) || exporting == Some(false) {
                continue;
            }
            // B/MW = z + u - v. Only real net exports can absorb z
            // metered MW. Exclude z*v > 0, otherwise a high-emission
            // fuel could be "exported" and immediately reimported at
            // 1x in the same anonymous category. Single-key equalities
            // already determine the sign and need no discrete choice.
            let terminal = mentioned.then(|| {
                let balance = internal(&dest);
                problem.target.push(metatorio_production::TargetSpec {
                    constant: 0.,
                    coefficients: [(dest.clone(), 1. / MW), (balance.clone(), -1.)]
                        .into_iter()
                        .collect(),
                });
                emit([(balance.clone(), 1.)].into_iter().collect()); // u
                if exporting.is_some() {
                    return balance;
                }
                let metered = internal(&dest);
                let z = emit(
                    [(metered.clone(), -1.), (balance.clone(), 1.)]
                        .into_iter()
                        .collect(),
                );
                let v = emit([(balance, -1.)].into_iter().collect());
                result.exclusive.push([z, v]);
                metered
            });
            for (s, _, private) in &grades {
                if s != &dest && !accepts(s, &dest) {
                    continue;
                }
                let mut flow = Flow::default();
                flow.insert(private.clone(), -1.);
                if let Some(terminal) = &terminal {
                    flow.insert(terminal.clone(), 1.);
                    if s != &dest {
                        flow.insert(s.clone(), -MW);
                        flow.insert(dest.clone(), MW);
                    }
                    emit(flow);
                } else {
                    // A regular non-spent surplus can be discarded. Consume
                    // both the physical MW and its meter, never the meter alone.
                    flow.insert(s.clone(), -MW);
                    result.vent.push((emit(flow), s.clone()));
                }
            }
        }
        result.grades = grades;
        Ok(result)
    }
}

fn accepts<K: Key>(s: &K, d: &K) -> bool {
    s.location() == d.location() && s.flow().supplies_burner(d.flow())
}

#[derive(Hash, PartialEq, Eq)]
struct Load<K> {
    demand: K,
    // Exact bits, without quantization. Nominal and fixed emissions per MW.
    rates: Vec<(K, u64, u64)>,
}

impl<K> Load<K> {
    fn sensitive(&self) -> bool {
        self.rates
            .iter()
            .any(|(_, p, e)| f64::from_bits(*p) != f64::from_bits(*e))
    }
}

/// Map the few metered assignments back to the original rows after the
/// sparse LP has been consumed. Never store a product of source × load IDs.
#[derive(Debug)]
pub(crate) struct Routing<K, R> {
    // A quoted recipe can be the first emission-sensitive consumer.
    // Retain the original sparse keys even if no private rows were needed.
    pub producers: Vec<(R, f64)>,
    supplies: Vec<Vec<(R, f64)>>,
    loads: Vec<Vec<(R, f64)>>,
    draws: Vec<(R, usize, usize)>,
    rates: Vec<Vec<(String, f64, f64)>>,
    pub(super) vent: Vec<(R, K)>,
    pub grades: Vec<(K, f64, K)>,
    pub exclusive: Vec<[R; 2]>,
    neutral: HashMap<K, R>,
}

impl<K, R> Default for Routing<K, R> {
    fn default() -> Self {
        Self {
            producers: vec![],
            supplies: vec![],
            loads: vec![],
            draws: vec![],
            rates: vec![],
            vent: vec![],
            grades: vec![],
            exclusive: vec![],
            neutral: HashMap::new(),
        }
    }
}

impl<K: Key, R: IndexKey> Routing<K, R> {
    pub fn ambiguous(&self) -> bool {
        !self.exclusive.is_empty()
    }

    /// Reconstruct the unbound physical recipe for pricing. This is the
    /// same row delivered by the independent paged expansion.
    pub fn nominal(&self, spec: &FlowSpec<K>, data: &BalanceModel<K, R>) -> Option<FlowSpec<K>> {
        if self.grades.is_empty() {
            return None;
        }
        let (slot, &mw) = spec
            .coefficients
            .iter()
            .find(|(k, v)| k.flow().internal() && **v < 0.)?;
        let id = self.neutral.get(slot)?;
        let mut out = spec.clone();
        out.coefficients.shift_remove(slot);
        for (key, &rate) in &data.flows[id].coefficients {
            if matches!(key.flow(), DualVar::Pollution { .. }) {
                out.coefficients.insert(key.clone(), -mw * rate);
            }
        }
        Some(out)
    }
}

type Receipts = HashMap<MechanicId, Vec<FuelDraw>>;
impl<K: Key, R: IndexKey + Copy> Routing<K, R> {
    pub fn active(&self) -> bool {
        !self.draws.is_empty()
    }

    pub fn decode(
        &self,
        result: &mut ProductionSolution<K, R>,
        identify: impl Fn(R) -> MechanicId,
    ) -> Result<Receipts, RuntimeError> {
        let mut receipts = Receipts::default();
        if !self.active() {
            return Ok(receipts);
        }
        let ProductionSolution::Solved { prim, sum, .. } = result else {
            if let ProductionSolution::NotSolved {
                no_provider,
                no_consumer,
                ..
            } = result
            {
                no_provider.retain(|k| !k.flow().internal());
                no_consumer.retain(|k| !k.flow().internal());
            }
            return Ok(receipts);
        };
        sum.retain(|k, _| !k.flow().internal());
        for (id, key) in &self.vent {
            *sum.entry(key.clone()).or_default() += MW * prim.get(id).copied().unwrap_or_default();
        }
        let remaining = |groups: &[Vec<(R, f64)>]| {
            groups
                .iter()
                .map(|terms| {
                    terms
                        .iter()
                        .rev()
                        .filter_map(|(id, mw)| {
                            let amount = prim.get(id).copied().unwrap_or_default() * mw;
                            (amount > 0.).then(|| (identify(*id), amount))
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let mut sources = remaining(&self.supplies);
        let mut loads = remaining(&self.loads);
        for &(id, _) in loads.iter().flatten() {
            receipts.entry(id).or_default();
        }
        for &(edge, s, d) in &self.draws {
            let mut left = prim.get(&edge).copied().unwrap_or_default();
            let tol = left * 1e-8 + 1e-12;
            while left > 0. {
                let (Some((source, a)), Some((dest, b))) =
                    (sources[s].last_mut(), loads[d].last_mut())
                else {
                    if left <= tol {
                        break;
                    }
                    return Err(RuntimeError::InvalidValue(format!(
                        "无法复核燃料分配，尚有 {} W 没有对应的物品或用能设备",
                        left * MW
                    )));
                };
                let amount = left.min(*a).min(*b);
                receipts.get_mut(dest).unwrap().push(FuelDraw {
                    source: *source,
                    watts: amount * MW,
                    emission_delta: self.rates[d]
                        .iter()
                        .filter_map(|(name, nominal, fixed)| {
                            let rate = adjusted_emissions(*nominal, *fixed, self.grades[s].1);
                            let delta = (rate - nominal) * amount;
                            (delta != 0.).then(|| (name.clone(), delta))
                        })
                        .collect(),
                });
                *a -= amount;
                *b -= amount;
                left -= amount;
                if *a == 0. {
                    sources[s].pop();
                }
                if *b == 0. {
                    loads[d].pop();
                }
            }
        }
        Ok(receipts)
    }
}

/// Full candidate matrices and the writeback certificate must compile
/// the same conservation law, even when the latter contains just two rows.
pub(crate) fn candidates(
    store: &PrototypeStore,
    entries: &[Mechanic],
    problem: &mut BalanceModel<DualVar, super::ExpandedVarId>,
) -> Result<Routing<DualVar, super::ExpandedVarId>, RuntimeError> {
    use super::ExpandedVarId;
    let mut fuel = Inputs::default();
    for (i, mechanism) in entries.iter().enumerate() {
        let id = ExpandedVarId::Mechanic(MechanicId(i as u64));
        if matches!(
            mechanism,
            Mechanic::ItemFuel(_) | Mechanic::FusionReactor(_)
        ) && problem.flows.contains_key(&id)
        {
            fuel.note(store, id, mechanism);
        }
    }
    let mut next = problem.flows.len()..;
    let routing = fuel.lower(problem, || ExpandedVarId::Conversion(next.next().unwrap()))?;
    if routing.active() {
        super::classify_balances(problem, |i| i);
    }
    Ok(routing)
}

// The restricted master can eliminate all fuel-assignment rows when
// emissions have zero weight. Its supported independent budgets already
// exclude physical flows. Replay always uses the full physical model.
#[cfg(feature = "highs")]
pub(crate) fn emission_targets<'a, K: Key>(
    targets: &'a [crate::FlowTarget<K>],
    expressions: &'a [crate::TargetExpression<K>],
) -> impl Iterator<Item = &'a K> {
    targets
        .iter()
        .map(|t| &t.flow)
        .chain(
            expressions
                .iter()
                .flat_map(|e| &e.terms)
                .filter(|t| t.coefficient != 0.)
                .map(|t| &t.flow),
        )
        .filter(|k| matches!(k.flow(), DualVar::Pollution { .. }))
}
