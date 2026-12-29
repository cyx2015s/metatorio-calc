//! Physical fuels are a machine choice, not an interchangeable number of joules.
//! The only extra temperature keys introduced here belong to the local plant.
use super::*;
use metatorio_core::{
    DualVar, FluidHeatMechanic, Fuel, LocatedMechanic, Location, energy::fluid_energy_bounds,
};
use metatorio_data::types::FluidEnergySource;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

mod boilers;
mod grades;
mod inlet_limits;
mod inlets;
mod notices;
use grades::is_producer;
pub(crate) use inlet_limits::explain_inlets;
pub(crate) use notices::planning_notices;

type Grades = BTreeMap<String, BTreeSet<Temperature>>;

#[derive(Default)]
pub(crate) struct LocalInputs<'a> {
    grades: Grades,
    // A range names useful endpoints for controllable devices but cannot
    // itself attest that either endpoint is supplied.
    requested: Grades,
    // Only explicit physical-column meters distinguish an otherwise
    // interchangeable chemical inlet from a locked one.
    measured: Grades,
    pub(super) heat_temperatures: Vec<f64>,
    abstract_balance: Vec<&'a DualVar>,
    retained: Vec<&'a Mechanic>,
    disabled: Vec<&'a Mechanic>,
    // Exact membership for physical enumeration. The ordered slice above
    // also feeds the inverse mapping to compact effect classes.
    pub(super) exclusions: super::existing::Exclusions<'a>,
}

impl<'a> LocalInputs<'a> {
    /// A measurement is a request for an exact controllable grade, not a
    /// provider. It cannot authorize converters or supply on its own. Unlike
    /// balances, interval measurements match neither endpoint individually.
    pub(crate) fn requesting(mut self, measured: &[&DualVar]) -> Self {
        for key in measured {
            match key {
                DualVar::HeatAt { temperature } => self.heat_temperatures.push(temperature.0),
                _ => include_grade(&mut self.measured, key),
            }
        }
        self
    }

    pub(crate) fn retained(&self) -> &[&'a Mechanic] {
        &self.retained
    }

    pub(crate) fn disabled(&self) -> &[&'a Mechanic] {
        &self.disabled
    }

    pub(crate) fn new(
        balances: impl Iterator<Item = &'a DualVar>,
        retained: impl Iterator<Item = &'a Mechanic>,
    ) -> Self {
        let mut result = Self {
            retained: retained.collect(),
            ..Default::default()
        };
        for key in balances {
            match key {
                DualVar::HeatAt { temperature } => result.heat_temperatures.push(temperature.0),
                DualVar::FluidHeat { .. } | DualVar::FluidFuel { .. } => {
                    result.abstract_balance.push(key)
                }
                DualVar::Fluid {
                    name,
                    temperature: [lo, hi],
                } if lo < hi => {
                    result
                        .requested
                        .entry(name.to_owned())
                        .or_default()
                        .extend([lo, hi]);
                }
                _ => include_grade(&mut result.grades, key),
            }
        }
        result
    }

    // The same policy governs direct rows, packed aliases, fuel grades,
    // delayed pricing and quote windows at precisely one site.
    fn preserved(
        balances: impl Iterator<Item = &'a DualVar>,
        rows: impl Iterator<Item = (bool, &'a Mechanic)>,
    ) -> Self {
        let mut local = Self::new(balances, std::iter::empty());
        let mut excluded = super::existing::Index::new();
        for (enabled, mechanic) in rows {
            if enabled {
                local.retained.push(mechanic);
            } else if excluded.insert(mechanic) == local.disabled.len() {
                local.disabled.push(mechanic);
            }
        }
        local.exclusions = super::existing::Exclusions::new(excluded, &local.disabled);
        local
    }

    pub(crate) fn filter_generated(&self, rows: &mut Vec<Mechanic>) {
        if !self.disabled.is_empty() {
            rows.retain(|m| self.exclusions.find(m).is_none());
        }
    }

    pub(crate) fn factory(f: &'a crate::FactoryFrame, preserve: bool) -> Self {
        let entries = if preserve {
            f.mechanics.as_slice()
        } else {
            &[]
        };
        Self::preserved(
            f.balance_keys(),
            entries.iter().map(|m| (m.enabled, &m.mechanic)),
        )
    }

    pub(crate) fn universe(u: &'a crate::UniverseFrame, here: &Location, preserve: bool) -> Self {
        let entries = if preserve {
            u.mechanics.as_slice()
        } else {
            &[]
        };
        Self::preserved(
            u.balance_keys()
                .filter(|e| &e.location == here)
                .map(|e| &e.flow),
            entries.iter().filter_map(|m| match &m.mechanic {
                LocatedMechanic::Local(local) if &local.location == here => {
                    Some((m.enabled, &local.mechanic))
                }
                _ => None,
            }),
        )
    }

    /// A local supply or signed target can be hotter or colder than any catalog
    /// outlet. Add only its exact grade, within the same physical bounds.
    /// The shared temperature table is never modified by a local choice.
    pub(super) fn generator_points(
        &self,
        name: &str,
        catalog: &[Temperature],
        [lo, hi]: [Temperature; 2],
        zero_power: f64,
        fallback: Option<Temperature>,
    ) -> Vec<Temperature> {
        let usable = |t: &Temperature| f64::from(*t) > zero_power && (lo..=hi).contains(t);
        let mut points: Vec<_> = catalog.iter().copied().filter(usable).collect();
        if points.is_empty() {
            // Preserve the existing rated fallback, even with a local supply.
            points.extend(fallback.filter(usable));
        }
        if self.grades.contains_key(name)
            || self.requested.contains_key(name)
            || self.measured.contains_key(name)
        {
            points.extend(self.local_points(name).filter(usable));
            points.sort_unstable();
            points.dedup();
        }
        points
    }

    fn local_points(&self, name: &str) -> impl Iterator<Item = Temperature> + '_ {
        self.grades
            .get(name)
            .into_iter()
            .chain(self.requested.get(name))
            .chain(self.measured.get(name))
            .flatten()
            .copied()
    }

    /// Combustion is independent of temperature. The transfer graph
    /// handles every accepted supply with one interval column. Only
    /// a physical measurement of a particular point needs another
    /// choice, and a singleton inlet already has exactly that flow key.
    pub(super) fn combustion_grades<'p>(
        &'p self,
        name: &str,
        [lo, hi]: [Temperature; 2],
    ) -> impl Iterator<Item = Option<Temperature>> + use<'p> {
        let points = self
            .measured
            .get(name)
            .filter(|_| lo < hi)
            .into_iter()
            .flat_map(move |t| t.range(lo..=hi).copied().map(Some));
        std::iter::once(None).chain(points)
    }

    fn has_abstract_balance(&self, source: &FluidEnergySource) -> bool {
        self.abstract_balance.iter().any(|key| {
            let filter = match key {
                DualVar::FluidFuel { filter } if source.burns_fluid() => filter,
                DualVar::FluidHeat { filter } if !source.burns_fluid() => filter,
                _ => return false,
            };
            source
                .fluid_box
                .filter
                .as_deref()
                .is_none_or(|f| f.is_empty() || f == filter)
        })
    }
}

fn include_grade(grades: &mut Grades, key: &DualVar) {
    if let DualVar::Fluid {
        name,
        temperature: [lo, hi],
    } = key
        && lo == hi
    {
        grades.entry(name.clone()).or_default().insert(*lo);
    }
}

fn source(record: PrototypeRecord<'_>) -> Option<&FluidEnergySource> {
    let energy = record
        .component::<CraftingMachineComponent>()
        .map(|m| &m.energy_source)
        .or_else(|| {
            record
                .component::<MiningDrillComponent>()
                .map(|m| &m.energy_source)
        })
        .or_else(|| {
            record
                .component::<BoilerComponent>()
                .map(|m| &m.energy_source)
        })
        .or_else(|| {
            record
                .component::<ReactorComponent>()
                .map(|m| &m.energy_source)
        })?;
    match energy {
        EnergySource::Fluid(s) => Some(s),
        _ => None,
    }
}

// An abstract balance shares its LP row with physical conversions.
// Allow that row only if exchanging any two accepted fluids loses no machine
// constraint, output or emissions coefficient. A filter may imply fixed usage
// even without a declared per-tick rate.
fn lossless(store: &PrototypeStore, s: &FluidEnergySource) -> bool {
    if s.fluid_usage_per_tick > 0.
        || (!s.scale_fluid_usage.unwrap_or(false)
            && s.fluid_box.filter.as_deref().is_some_and(|f| !f.is_empty()))
    {
        return false;
    }
    let mut compatible = false;
    for (name, fluid) in
        store.matching_fluids(s.fluid_box.filter.as_deref().filter(|v| !v.is_empty()))
    {
        // Compare with what independent FluidFuel/FluidHeat conversions
        // can put on the shared row, even an entirely excluded inlet range.
        if !metatorio_core::energy::fluid_energy_carrier(s, name, fluid) {
            continue;
        }
        let bounds = [fluid.default_temperature, fluid.max_temperature()];
        if fluid_energy_bounds(s, name, fluid) != Some(bounds)
            || Temperature::range(bounds).is_none()
            || s.effective_spent_fluid(fluid).is_some()
            || (fluid.emissions_multiplier != 1.
                && s.emissions_per_minute.values().any(|&v| v != 0.))
        {
            return false;
        }
        compatible = true;
    }
    compatible
}

type Choice = Option<Arc<Fuel>>;
#[derive(Default)]
pub(super) struct FuelCatalog(HashMap<String, Vec<Choice>>);

impl FuelCatalog {
    pub(super) fn choices(&self, machine: &str) -> &[Choice] {
        self.0.get(machine).map(Vec::as_slice).unwrap_or(&[None])
    }

    fn compile(
        &mut self,
        store: &PrototypeStore,
        inputs: &LocalInputs<'_>,
        id: &str,
        s: &FluidEnergySource,
    ) {
        let mut choices = Vec::new();
        if inputs.has_abstract_balance(s) && lossless(store, s) {
            choices.push(None);
        }
        for (name, fluid, bounds) in inlets::energy(store, s) {
            let Some([lo, hi]) = Temperature::range(bounds) else {
                continue;
            };
            let mut add = |temperature| {
                choices.push(Some(Arc::new(Fuel::Fluid {
                    fluid: name.to_owned(),
                    temperature,
                })))
            };
            if s.burns_fluid() {
                inputs.combustion_grades(name, [lo, hi]).for_each(add);
            } else {
                // A measured inlet can consume a hotter supply via cooling.
                // Like a generator it can request a grade, but that request
                // alone cannot create a physical converter or local supply.
                let mut points: BTreeSet<_> = inputs.local_points(name).collect();
                // Retain the highest accepted grade even when external sources
                // are implicit. Never borrow producer grades from another planet.
                points.insert(hi);
                if s.minimum_input_temperature.is_some() {
                    points.insert(lo);
                }
                for point in points {
                    if f64::from(point) > fluid.default_temperature && (lo..=hi).contains(&point) {
                        add(Some(point));
                    }
                }
            }
        }
        self.0.insert(id.to_owned(), choices);
    }

    fn bind_fixed(&self, fixed: &mut Vec<Mechanic>) {
        if self.0.is_empty() {
            return;
        }
        let mut extra = Vec::new();
        fixed.retain_mut(|m| {
            let (id, fuel) = match m {
                Mechanic::Boiler(b) => (&b.boiler.id, &mut b.fuel),
                Mechanic::Reactor(r) => (&r.reactor.id, &mut r.fuel),
                _ => return true,
            };
            let Some(choices) = self.0.get(id) else {
                return true;
            };
            let Some((first, rest)) = choices.split_first() else {
                return false;
            };
            *fuel = first.as_deref().cloned();
            for choice in rest {
                let mut other = m.clone();
                match &mut other {
                    Mechanic::Boiler(b) => b.fuel = choice.as_deref().cloned(),
                    Mechanic::Reactor(r) => r.fuel = choice.as_deref().cloned(),
                    _ => unreachable!(),
                }
                extra.push(other);
            }
            true
        });
        fixed.append(&mut extra);
    }
}

pub(super) fn bind(
    ctx: &Context<'_>,
    options: &EnumerateOptions,
    access: Option<&Accessibility>,
    environment: &mut SurfaceEnvironment,
    fixed: &mut Vec<Mechanic>,
    inputs: &mut LocalInputs<'_>,
    enumeration: &mut Enumeration,
) -> Result<(), String> {
    let store = ctx.prototype;
    let mut thermal = Vec::new();
    for r in store.group(PrototypeGroup::Entity) {
        let Some(s) = source(r) else { continue };
        if !entity_available(store, r, options, environment) {
            continue;
        }
        environment.fuels.compile(store, inputs, &r.name, s);
        if !s.burns_fluid() {
            thermal.push((&r.identity().name, s));
        }
    }
    // Recipe-only quotes omit fixed columns from their result, but the
    // candidates must see the same local boilers and other hot outlets.
    let mut quote_basis = Vec::new();
    let basis = if !thermal.is_empty() && fixed.is_empty() {
        // Item launch conversions are never fluid or heat producers.
        enumerate_simple(store, ctx, options, environment, None, &mut quote_basis);
        super::enumerate_processes(store, options, environment, &mut quote_basis)?;
        // Panels cannot supply hot fluid. A recipe quote must not depend
        // on an unrelated storage provider just because a heater exists.
        enumerate_energy(store, ctx, options, environment, inputs, &mut quote_basis);
        quote_basis.as_slice()
    } else {
        fixed.as_slice()
    };
    // Only a thermal fuel inlet needs grades before the candidate pass. An
    // additional inlet can expose another outlet (e.g. a lower-temperature
    // spent fluid). Eligible grades and fuel choices grow monotonically over
    // the finite set of local, declared outlets. Stop at the least fixed point.
    let mut grew = !thermal.is_empty();
    if grew && let Some(site) = &mut environment.variants {
        site.cache_revisited_pairs();
    }
    while grew {
        if metatorio_tasks::check_cancelled().is_err() {
            return Ok(());
        }
        let mut producers: Vec<_> = basis.iter().filter(|m| is_producer(m)).cloned().collect();
        environment.fuels.bind_fixed(&mut producers);
        inputs.observe_fixed(ctx, &producers);
        families::visit_families(store, ctx, options, environment, access, |family| {
            enumeration.probe_grades(ctx, &family, inputs)
        })?;
        grew = false;
        for &(id, s) in &thermal {
            let count = environment.fuels.choices(id).len();
            environment.fuels.compile(store, inputs, id, s);
            grew |= environment.fuels.choices(id).len() > count;
        }
    }
    environment.fuels.bind_fixed(fixed);
    inputs.observe_fixed(ctx, fixed);
    Ok(())
}
