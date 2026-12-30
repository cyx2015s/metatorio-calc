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
use super::{ExpandedVarId, FuelDraw, MechanicId, RuntimeError};
use crate::flow::FlowKey as Key;
use metatorio_core::{DualVar, LocalActivity};
use metatorio_data::{ItemComponent, store::PrototypeStore};
use metatorio_factorio_output::FlowChannel;
use metatorio_production::{BalanceModel, FlowSpec, ProductionSolution};
use metatorio_solver::{AIndexMap, Sparse as Flow};
use std::collections::HashMap;

pub(crate) const MW: f64 = 1_000_000.;

/// Column generation must pin exactly the same emission-sensitive families
/// that the full model meters. A non-finite multiplier must reach lower()
/// and be rejected there, never be treated as a neutral supplier.
#[inline]
pub(crate) fn metered_supply<'a>(
    store: &PrototypeStore,
    row: &'a LocalActivity,
) -> Option<(&'a str, f64)> {
    let id = &row.components().solid_fuel_input()?.id;
    let multiplier = store
        .item(id)?
        .component::<ItemComponent>()?
        .fuel_emissions_multiplier;
    (multiplier != 1.).then_some((id, multiplier))
}

#[inline]
pub(crate) fn electric_emissions(
    store: &PrototypeStore,
    row: &LocalActivity,
) -> Option<Vec<(String, f64)>> {
    let fixed = row.components().auxiliary_emissions(store)?;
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
#[derive(Default)]
pub(crate) struct Inputs {
    suppliers: Vec<(ExpandedVarId, f64)>,
    electric: HashMap<ExpandedVarId, Vec<(String, f64)>>,
}

impl Inputs {
    pub fn note(&mut self, store: &PrototypeStore, id: ExpandedVarId, row: &LocalActivity) {
        if let Some((_, multiplier)) = metered_supply(store, row) {
            self.suppliers.push((id, multiplier));
        }
        if let Some(fixed) = electric_emissions(store, row) {
            self.electric.insert(id, fixed);
        }
    }

    pub fn lower<K: Key>(
        self,
        problem: &mut BalanceModel<K, ExpandedVarId>,
        mut next: impl FnMut() -> ExpandedVarId,
        routing: &mut super::routing::Routing<K>,
        mut record: Option<&mut Vec<(ExpandedVarId, super::conversion::ResourceTransfer)>>,
    ) -> Result<Routing<K>, RuntimeError> {
        let mut result = Routing::default();
        if self.suppliers.is_empty() {
            return Ok(result);
        }
        // These private columns also move public power between compatible
        // ports. A burn, a direct export and a vent use the same physical
        // conversion. Only the burn creates a per-machine FuelDraw.
        let mut transfer = |id, supply: &K, demand: &K, from_channel, to_channel| {
            if let Some(rows) = &mut record {
                rows.push((
                    id,
                    super::conversion::ResourceTransfer {
                        from_channel,
                        to_channel,
                        location: supply.location().cloned(),
                        from: supply.flow().clone(),
                        to: demand.flow().clone(),
                        amount: MW,
                        released_heat_watts: 0.,
                    },
                ));
            }
        };
        struct Burner;
        let mut serial = 0;
        let mut internal = |site: &K| {
            serial += 1;
            site.at_site(DualVar::private::<Burner>(serial))
        };
        // Distinct quality or fuel rows may share exactly the same supply
        // key and multiplier. Keep the original rows for physical replay.
        let mut supplies = AIndexMap::<(K, u64), Vec<(ExpandedVarId, f64)>>::default();
        // Unavailable candidates have no column. Resolve membership only
        // here, once per metered converter, never per candidate loadout.
        for (id, multiplier) in self.suppliers {
            let Some(column) = problem.flows.get(&id) else {
                continue;
            };
            let Some((s, &power)) = column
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
            result.producers.push((id, multiplier));
            supplies
                .entry((s.clone(), multiplier.to_bits()))
                .or_default()
                .push((id, power / MW));
        }
        if supplies.is_empty() {
            return Ok(result);
        }

        let mut loads = AIndexMap::<Load<K>, Vec<(ExpandedVarId, f64)>>::default();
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
                let replaced = problem.flows.insert(id, FlowSpec::variable(flow, 0.));
                assert!(replaced.is_none());
                Ok(id)
            };
            let burner = FlowChannel::Fuel(grades.len() + result.loads.len() + 1);
            let neutral = make(None)?;
            transfer(
                neutral,
                &load.demand,
                &load.demand,
                FlowChannel::Shared,
                burner,
            );
            result.neutral.insert(slot.clone(), neutral);
            for (source, grade) in grades.iter().enumerate() {
                if accepts(&grade.0, &load.demand) {
                    let assignment = make(Some(grade))?;
                    transfer(
                        assignment,
                        &grade.0,
                        &load.demand,
                        FlowChannel::Fuel(source + 1),
                        burner,
                    );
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
            for (source, (s, _, private)) in grades.iter().enumerate() {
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
                    surplus.push((source, s.clone(), private.clone(), d.clone()));
                }
            }
        }
        let mut emit = |flow: Flow<K>| {
            let id = next();
            let replaced = problem.flows.insert(id, FlowSpec::variable(flow, 0.));
            assert!(replaced.is_none());
            id
        };
        for (source, s, private, d) in surplus {
            let flow = [(s.clone(), -MW), (private, -1.)].into_iter().collect();
            let id = emit(flow);
            transfer(
                id,
                &s,
                &d,
                FlowChannel::Fuel(source + 1),
                FlowChannel::Outlet,
            );
            routing.vent.push((id, d, MW));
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
            use super::routing::Exit;
            let terminal = routing.terminal(
                &mut problem.target,
                &dest,
                MW,
                dest.flow().requires_energy_use() || problem.strict_sink,
                &mut emit,
            );
            if matches!(terminal, Exit::Closed) {
                continue;
            }
            for (source, (s, _, private)) in grades.iter().enumerate() {
                if s != &dest && !accepts(s, &dest) {
                    continue;
                }
                let mut flow = Flow::default();
                flow.insert(private.clone(), -1.);
                if let Exit::Target(terminal) = &terminal {
                    flow.insert(terminal.clone(), 1.);
                    if s != &dest {
                        flow.insert(s.clone(), -MW);
                        flow.insert(dest.clone(), MW);
                    }
                    let id = emit(flow);
                    transfer(
                        id,
                        s,
                        &dest,
                        FlowChannel::Fuel(source + 1),
                        FlowChannel::Outlet,
                    );
                } else {
                    // A regular non-spent surplus can be discarded. Consume
                    // both the physical MW and its meter, never the meter alone.
                    flow.insert(s.clone(), -MW);
                    let id = emit(flow);
                    transfer(id, s, s, FlowChannel::Fuel(source + 1), FlowChannel::Outlet);
                    routing.vent.push((id, s.clone(), MW));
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
pub(crate) struct Routing<K> {
    // A quoted recipe can be the first emission-sensitive consumer.
    // Retain the original sparse keys even if no private rows were needed.
    pub producers: Vec<(ExpandedVarId, f64)>,
    supplies: Vec<Vec<(ExpandedVarId, f64)>>,
    loads: Vec<Vec<(ExpandedVarId, f64)>>,
    draws: Vec<(ExpandedVarId, usize, usize)>,
    rates: Vec<Vec<(String, f64, f64)>>,
    pub grades: Vec<(K, f64, K)>,
    neutral: HashMap<K, ExpandedVarId>,
}

impl<K> Default for Routing<K> {
    fn default() -> Self {
        Self {
            producers: vec![],
            supplies: vec![],
            loads: vec![],
            draws: vec![],
            rates: vec![],
            grades: vec![],
            neutral: HashMap::new(),
        }
    }
}

impl<K: Key> Routing<K> {
    /// Reconstruct the unbound physical recipe for pricing. This is the
    /// same row delivered by the independent paged expansion.
    pub fn nominal(
        &self,
        spec: &FlowSpec<K>,
        data: &BalanceModel<K, ExpandedVarId>,
    ) -> Option<FlowSpec<K>> {
        if self.grades.is_empty() {
            return None;
        }
        let (slot, &mw) = spec
            .coefficients
            .iter()
            .find(|(k, v)| k.flow().internal() && **v < 0. && self.neutral.contains_key(*k))?;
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

#[derive(Default)]
pub(crate) struct Receipts {
    groups: HashMap<MechanicId, usize>,
    draws: HashMap<MechanicId, Vec<FuelDraw>>,
}
impl Receipts {
    pub(crate) fn load(
        &mut self,
        mechanic: MechanicId,
        amount: f64,
        cost: f64,
    ) -> super::MechanicSolution {
        super::MechanicSolution {
            mechanic,
            amount,
            cost,
            fuel_draws: self.draws.remove(&mechanic),
            fuel_group: self.groups.get(&mechanic).copied(),
        }
    }
}

impl<K: Key> Routing<K> {
    pub fn active(&self) -> bool {
        !self.draws.is_empty()
    }

    pub fn decode(
        &self,
        result: &mut ProductionSolution<K, ExpandedVarId>,
    ) -> Result<Receipts, RuntimeError> {
        let mut receipts = Receipts::default();
        if !self.active() {
            return Ok(receipts);
        }
        let ProductionSolution::Solved { prim, .. } = result else {
            return Ok(receipts);
        };
        let remaining = |groups: &[Vec<(ExpandedVarId, f64)>]| {
            groups
                .iter()
                .map(|terms| {
                    terms
                        .iter()
                        .rev()
                        .filter_map(|(id, mw)| {
                            let amount = prim.get(id).copied().unwrap_or_default() * mw;
                            (amount > 0.)
                                .then(|| (id.mechanic().expect("physical fuel row"), amount))
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let mut sources = remaining(&self.supplies);
        let mut loads = remaining(&self.loads);
        // Group identity belongs to the physical LP, whereas allocating
        // watts among its equivalent members is only an accounting choice.
        for (group, members) in sources.iter().chain(&loads).enumerate() {
            receipts
                .groups
                .extend(members.iter().map(|&(id, _)| (id, group + 1)));
        }
        for &(id, _) in loads.iter().flatten() {
            receipts.draws.entry(id).or_default();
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
                receipts.draws.get_mut(dest).unwrap().push(FuelDraw {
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

// A global pollution budget sees retained sites as well. Located meters
// and targets only pin fuel assignments at the specified sites. Build this
// index once, before selecting either seed or delayed burner configurations.
#[cfg(feature = "highs")]
pub(crate) fn emission_sites<'a, K: Key>(
    budgets: &'a [crate::analysis::Budget],
    targets: &'a [crate::FlowTarget<K>],
    expressions: &'a [crate::TargetExpression<K>],
) -> impl Fn(Option<&metatorio_core::Location>) -> bool + 'a {
    use crate::analysis::{Indicator, Measure};
    let mut sites = targets
        .iter()
        .map(|t| &t.flow)
        .chain(
            expressions
                .iter()
                .flat_map(|e| e.active_terms())
                .map(|t| &t.flow),
        )
        .filter(|k| matches!(k.flow(), DualVar::Pollution { .. }))
        .map(|k| k.location())
        .collect::<std::collections::HashSet<_>>();
    for b in budgets {
        match &b.metric {
            Indicator::Pollution(_) => {
                sites.insert(None);
                break;
            }
            Indicator::Linear(def) => {
                for term in &def.terms {
                    if matches!(
                        term.measure,
                        Measure::NetInput(DualVar::Pollution { .. })
                            | Measure::NetOutput(DualVar::Pollution { .. })
                    ) {
                        sites.insert(term.location.as_ref());
                    }
                }
            }
            _ => {}
        }
    }
    let global = sites.contains(&None);
    move |site| global || sites.contains(&site)
}
