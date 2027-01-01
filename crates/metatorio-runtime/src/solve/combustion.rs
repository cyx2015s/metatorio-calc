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
use super::{ExpandedVarId, FuelDraw, MechanicId, ResourceBalance, RuntimeError};
use metatorio_core::dual_var::role as port;
use metatorio_core::resource::{FlowView, Resource};
use metatorio_core::{DualVar, LocalActivity};
use metatorio_data::{ItemComponent, store::PrototypeStore};
use metatorio_factorio_output::{FlowChannel, ResourceTransfer};
use metatorio_production::BalanceModel;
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

pub(crate) fn burner_inlet<'a>(
    mut terms: impl Iterator<Item = (&'a Resource, f64)>,
) -> Option<(&'a Resource, f64)> {
    terms.find(|(k, v)| *v < 0. && k.flow.is::<port::ItemFuel>())
}

/// Fuel can change only the signed emissions at its own physical inlet.
pub(crate) fn burner_pollutant<'a>(inlet: &Resource, key: &'a Resource) -> Option<&'a str> {
    let port::Pollution { name } = key.flow.get()?;
    (inlet.domain() == key.domain()).then_some(name)
}

/// Per MW, keyed by exact f64 bits so distinct physical vectors never
/// coalesce. The load witness uses the same rates as the LP.
pub(crate) fn emission_rates<'a>(
    flow: impl IntoIterator<Item = (&'a Resource, f64)>,
    demand: &Resource,
    electric: &[(String, f64)],
    mw: f64,
) -> Vec<(Resource, u64, u64)> {
    let mut rates = Vec::new();
    for (key, value) in flow {
        if let Some(name) = burner_pollutant(demand, key) {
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
        let key = demand.at_site(DualVar::pollution(name.clone()));
        if *value != 0. && !rates.iter().any(|(k, _, _)| k == &key) {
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

    pub fn lower(
        self,
        problem: &mut BalanceModel<Resource, ExpandedVarId>,
        mut next: impl FnMut() -> ExpandedVarId,
        routing: &mut super::routing::Routing,
        record: Option<&mut super::conversion::Connections>,
    ) -> Result<Routing, RuntimeError> {
        let mut result = Routing::default();
        if self.suppliers.is_empty() {
            return Ok(result);
        }
        // These private columns also move public power between compatible
        // ports. A burn, a direct export and a vent use the same physical
        // conversion. Only the burn creates a per-machine FuelDraw.
        let (mut record, mut channels) =
            record.map(|r| (&mut r.transfers, &mut r.channels)).unzip();
        let mut qualify = |id: ExpandedVarId, key: &Resource, channel: FlowChannel| {
            if let Some(rows) = &mut channels {
                rows.entry(id.mechanic().expect("physical fuel row"))
                    .or_default()
                    .push((key.clone(), channel));
            }
        };
        let mut transfer = |id, supply: &Resource, demand: &Resource, from_channel, to_channel| {
            if let Some(rows) = &mut record {
                rows.push((
                    id,
                    ResourceTransfer {
                        from_channel,
                        to_channel,
                        from: supply.resource(),
                        to: demand.resource(),
                        amount: MW,
                        heat: None,
                    },
                ));
            }
        };
        struct Burner;
        let mut serial = 0;
        let mut internal = |site: &Resource| {
            serial += 1;
            site.at_site(DualVar::private::<Burner>(serial))
        };
        // Distinct quality or fuel rows may share exactly the same supply
        // key and multiplier. Keep the original rows for physical replay.
        let mut supplies = AIndexMap::<(Resource, u64), Vec<(ExpandedVarId, f64)>>::default();
        // Unavailable candidates have no column. Resolve membership only
        // here, once per metered converter, never per candidate loadout.
        for (id, multiplier) in self.suppliers {
            let Some(column) = problem.activities.get(&id) else {
                continue;
            };
            let Some((s, power)) = column
                .terms()
                .find(|(k, v)| k.flow().is::<port::ItemFuelSupply>() && *v > 0.)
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

        let mut loads = AIndexMap::<Load, Vec<(ExpandedVarId, f64)>>::default();
        for (i, spec) in problem.activities.iter().enumerate() {
            let &id = spec.key;
            if i.is_multiple_of(4096) {
                super::check_solve_cancelled()?;
            }
            let Some((d, power)) = burner_inlet(spec.terms()) else {
                continue;
            };
            if !supplies.keys().any(|(s, _)| accepts(s, d)) {
                continue;
            }
            let mw = -power / MW;
            let fixed = self.electric.get(&id).map_or(&[][..], Vec::as_slice);
            let rates = emission_rates(spec.terms(), d, fixed, mw);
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
        let mut adjustments = AIndexMap::default();
        let mut grades = Vec::new();
        for ((s, m), lots) in supplies {
            if !selected.contains(&s) {
                continue;
            }
            let private = internal(&s);
            for &(id, mw) in &lots {
                qualify(id, &s, FlowChannel::Fuel(grades.len() + 1));
                adjustments.insert(id, (private.clone(), mw));
            }
            grades.push((s, f64::from_bits(m), private));
            result.supplies.push(lots);
        }

        for (load, rows) in loads {
            if !grades.iter().any(|(s, _, _)| accepts(s, &load.demand)) {
                continue;
            }
            let slot = internal(&load.demand);
            let burner = FlowChannel::Fuel(grades.len() + result.loads.len() + 1);
            for &(id, mw) in &rows {
                qualify(id, &load.demand, burner);
                adjustments.insert(id, (slot.clone(), -mw));
            }
            let mut make = |fuel: Option<&(Resource, f64, Resource)>| {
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
                problem
                    .activities
                    .activity(id, 0., flow)
                    .expect("unique conversion id");
                Ok(id)
            };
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
                    .map(|(resource, p, e)| (resource, f64::from_bits(p), f64::from_bits(e)))
                    .collect(),
            );
            result.loads.push(rows);
        }
        if !adjustments.is_empty() {
            problem.activities.revise(|column| {
                let (port, rate) = adjustments.swap_remove(column.key)?;
                let mut terms: Flow<_> = column
                    .terms()
                    .filter(|(k, _)| rate >= 0. || burner_pollutant(&port, k).is_none())
                    .map(|(k, v)| (k.clone(), v))
                    .collect();
                terms.insert(port, rate);
                Some(terms)
            });
        }
        // When S itself is owned by a target, its unburnt surplus may
        // still pass through a legal S -> D bridge and leave on an ordinary
        // non-spent D. Keep one such witness per supply. Adding a positive
        // D coefficient to the discard would let it feed a second burner.
        let owned = |k: &Resource| {
            problem
                .target
                .iter()
                .any(|t| t.coefficients.contains_key(k))
        };
        let mut surplus = Vec::new();
        if !problem.strict_sink {
            let demands = problem
                .activities
                .ports()
                .map(|(k, _)| k)
                .chain(problem.sources.keys())
                .filter(|k| {
                    k.flow().is::<port::ItemFuel>() && !k.flow().requires_energy_use() && !owned(k)
                })
                .collect::<Vec<_>>();

            for (source, (s, _, private)) in grades.iter().enumerate() {
                if s.flow().requires_energy_use() || !owned(s) {
                    continue;
                }
                if let Some(d) = demands.iter().copied().find(|d| accepts(s, d)) {
                    surplus.push((source, s.clone(), private.clone(), d.clone()));
                }
            }
        }
        let mut emit = |flow: Flow<Resource>| {
            let id = next();
            problem
                .activities
                .activity(id, 0., flow)
                .expect("unique conversion id");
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

fn accepts(s: &Resource, d: &Resource) -> bool {
    s.domain() == d.domain() && s.flow().supplies_burner(d.flow())
}

#[derive(Hash, PartialEq, Eq)]
struct Load {
    demand: Resource,
    // Exact bits, without quantization. Nominal and fixed emissions per MW.
    rates: Vec<(Resource, u64, u64)>,
}

impl Load {
    fn sensitive(&self) -> bool {
        self.rates
            .iter()
            .any(|(_, p, e)| f64::from_bits(*p) != f64::from_bits(*e))
    }
}

/// Map the few metered assignments back to the original rows after the
/// sparse LP has been consumed. Never store a product of source × load IDs.
#[derive(Debug)]
pub(crate) struct Routing {
    // A quoted recipe can be the first emission-sensitive consumer.
    // Retain the original sparse keys even if no private rows were needed.
    pub producers: Vec<(ExpandedVarId, f64)>,
    supplies: Vec<Vec<(ExpandedVarId, f64)>>,
    loads: Vec<Vec<(ExpandedVarId, f64)>>,
    draws: Vec<(ExpandedVarId, usize, usize)>,
    rates: Vec<Vec<(Resource, f64, f64)>>,
    pub grades: Vec<(Resource, f64, Resource)>,
    neutral: HashMap<Resource, ExpandedVarId>,
}

impl Default for Routing {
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

impl Routing {
    /// Reconstruct the unbound physical recipe for pricing. This is the
    /// same row delivered by the independent paged expansion.
    pub fn nominal<'a>(
        &self,
        column: metatorio_production::Activity<'a, Resource, ExpandedVarId, ()>,
        data: &'a BalanceModel<Resource, ExpandedVarId>,
    ) -> impl Iterator<Item = (&'a Resource, f64)> + Clone + 'a {
        let slot = if self.neutral.is_empty() {
            None
        } else {
            column.terms().find_map(|(k, v)| {
                if !k.flow().internal() || v >= 0. {
                    return None;
                }
                Some((k, v, *self.neutral.get(k)?))
            })
        };
        let emissions = slot.into_iter().flat_map(move |(_, mw, id)| {
            data.activities
                .get(&id)
                .expect("neutral fuel column")
                .terms()
                .filter(|(k, _)| k.flow().is::<port::Pollution>())
                .map(move |(k, v)| (k, -mw * v))
        });
        column
            .terms()
            .filter(move |(k, _)| slot.is_none_or(|(key, _, _)| key != *k))
            .chain(emissions)
    }
}

pub(crate) type Receipts = HashMap<MechanicId, Vec<FuelDraw>>;

impl Routing {
    pub fn active(&self) -> bool {
        !self.draws.is_empty()
    }

    /// Always walk the same ordered lots and check their coverage. The
    /// candidate solver needs no per-machine lists or emission copies.
    pub(super) fn assign(
        &self,
        prim: &Flow<ExpandedVarId>,
        mut receipts: Option<&mut Receipts>,
    ) -> Result<(), RuntimeError> {
        if !self.active() {
            return Ok(());
        }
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
        if let Some(out) = receipts.as_deref_mut() {
            for &(id, _) in loads.iter().flatten() {
                out.entry(id).or_default();
            }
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
                if let Some(out) = receipts.as_deref_mut() {
                    out.get_mut(dest).unwrap().push(FuelDraw {
                        source: *source,
                        watts: amount * MW,
                        emission_delta: self.rates[d]
                            .iter()
                            .filter_map(|(resource, nominal, fixed)| {
                                let rate = adjusted_emissions(*nominal, *fixed, self.grades[s].1);
                                let delta = (rate - nominal) * amount;
                                (delta != 0.).then(|| ResourceBalance {
                                    resource: resource.clone(),
                                    amount: delta,
                                })
                            })
                            .collect(),
                    });
                }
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
        Ok(())
    }
}

// A global pollution budget sees retained sites as well. Located meters
// and targets only pin fuel assignments at the specified sites. Build this
// index once, before selecting either seed or delayed burner configurations.
#[cfg(feature = "highs")]
pub(crate) fn emission_sites<'a>(
    budgets: &'a [metatorio_factorio_project::budget::Budget],
    targets: &'a [metatorio_factorio_project::FlowTarget<Resource>],
    expressions: &'a [metatorio_factorio_project::TargetExpression<Resource>],
) -> impl Fn(Option<&metatorio_core::Location>) -> bool + 'a {
    use metatorio_factorio_project::budget::{Indicator, Measure};
    let mut sites = targets
        .iter()
        .map(|t| &t.flow)
        .chain(
            expressions
                .iter()
                .flat_map(|e| e.active_terms())
                .map(|t| &t.flow),
        )
        .filter(|k| k.flow().is::<port::Pollution>())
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
                    if let Measure::NetInput(key) | Measure::NetOutput(key) = &term.measure
                        && key.is::<port::Pollution>()
                    {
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
