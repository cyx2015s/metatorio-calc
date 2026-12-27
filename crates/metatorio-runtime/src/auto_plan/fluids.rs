//! Physical fuels are a machine choice, not an interchangeable number of joules.
//! The only extra temperature keys introduced here belong to the local plant.
use super::*;
use metatorio_core::{
    DualVar, FluidHeatMechanic, Fuel, LocatedMechanic, Location,
    energy::{fluid_energy_bounds, integer_temperature_range},
};
use metatorio_data::types::FluidEnergySource;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

mod grades;
mod inlet_limits;
mod notices;
use grades::is_producer;
pub(crate) use inlet_limits::explain_inlets;
pub(crate) use notices::planning_notices;

type Grades = BTreeMap<String, BTreeSet<i32>>;

#[derive(Default)]
pub(crate) struct LocalInputs<'a> {
    grades: Grades,
    abstract_supply: Vec<&'a DualVar>,
    retained: Vec<&'a Mechanic>,
    disabled: Vec<&'a Mechanic>,
}

impl<'a> LocalInputs<'a> {
    pub(crate) fn retained(&self) -> &[&'a Mechanic] {
        &self.retained
    }

    pub(crate) fn disabled(&self) -> &[&'a Mechanic] {
        &self.disabled
    }

    pub(crate) fn new(
        sources: impl Iterator<Item = &'a DualVar>,
        retained: impl Iterator<Item = &'a Mechanic>,
    ) -> Self {
        let mut result = Self {
            retained: retained.collect(),
            ..Default::default()
        };
        for key in sources {
            match key {
                DualVar::FluidHeat { .. } | DualVar::FluidFuel { .. } => {
                    result.abstract_supply.push(key)
                }
                _ => include_grade(&mut result.grades, key),
            }
        }
        result
    }

    pub(crate) fn factory(f: &'a crate::FactoryDocument, preserve: bool) -> Self {
        let entries = if preserve {
            f.mechanics.as_slice()
        } else {
            &[]
        };
        let mut inputs = Self::new(
            f.external_inputs.iter().map(|e| &e.flow),
            entries.iter().filter(|m| m.enabled).map(|m| &m.mechanic),
        );
        inputs.disabled = entries
            .iter()
            .filter(|m| !m.enabled)
            .map(|m| &m.mechanic)
            .collect();
        inputs
    }

    pub(crate) fn universe(
        u: &'a crate::UniverseDocument,
        here: &Location,
        preserve: bool,
    ) -> Self {
        let entries = if preserve {
            u.mechanics.as_slice()
        } else {
            &[]
        };
        // Universe plans historically keep disabled rows as drafts.
        // Locations don't inherit factory-level candidate exclusions.
        Self::new(
            u.external_inputs
                .iter()
                .filter(|e| &e.flow.location == here)
                .map(|e| &e.flow.flow),
            entries.iter().filter_map(|m| match &m.mechanic {
                LocatedMechanic::Local(local) if m.enabled && &local.location == here => {
                    Some(&local.mechanic)
                }
                _ => None,
            }),
        )
    }

    /// A local external supply can be hotter or colder than any catalog
    /// outlet. Add only its exact grade, within the same physical bounds.
    /// Do not change the shared temperature table or split boiler steps.
    pub(super) fn generator_points(
        &self,
        name: &str,
        catalog: &[i32],
        [lo, hi]: [i32; 2],
        zero_power: f64,
        fallback: Option<i32>,
    ) -> Vec<i32> {
        let usable = |t: &i32| f64::from(*t) > zero_power && (lo..=hi).contains(t);
        let mut points: Vec<_> = catalog.iter().copied().filter(usable).collect();
        if points.is_empty() {
            // Preserve the existing rated fallback, even with a local supply.
            points.extend(fallback.filter(usable));
        }
        if let Some(local) = self.grades.get(name) {
            points.extend(local.iter().copied().filter(usable));
            points.sort_unstable();
            points.dedup();
        }
        points
    }

    fn has_abstract_supply(&self, source: &FluidEnergySource) -> bool {
        self.abstract_supply.iter().any(|key| {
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

// An abstract external source shares its LP row with physical conversions.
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
    for r in store.group(PrototypeGroup::Fluid) {
        let Some(fluid) = r.component::<FluidComponent>() else {
            continue;
        };
        // Compare with what independent FluidFuel/FluidHeat conversions
        // can put on the shared row, even an entirely excluded inlet range.
        if !metatorio_core::energy::fluid_energy_carrier(s, &r.name, fluid) {
            continue;
        }
        let bounds = [fluid.default_temperature, fluid.max_temperature()];
        if fluid_energy_bounds(s, &r.name, fluid) != Some(bounds)
            || integer_temperature_range(bounds).is_none()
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
        if inputs.has_abstract_supply(s) && lossless(store, s) {
            choices.push(None);
        }
        for r in store.group(PrototypeGroup::Fluid) {
            let Some(fluid) = r.component::<FluidComponent>() else {
                continue;
            };
            let Some([lo, hi]) =
                fluid_energy_bounds(s, &r.name, fluid).and_then(integer_temperature_range)
            else {
                continue;
            };
            let mut add = |temperature| {
                choices.push(Some(Arc::new(Fuel::Fluid {
                    fluid: r.name.clone(),
                    temperature,
                })))
            };
            if s.burns_fluid() {
                // One interval-valued inlet, independent of temperature.
                add(None);
            } else {
                let mut points = inputs.grades.get(&r.name).cloned().unwrap_or_default();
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
) {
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
        enumerate_simple(store, ctx, options, environment, &mut quote_basis);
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
    while grew {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        let mut producers: Vec<_> = basis.iter().filter(|m| is_producer(m)).cloned().collect();
        environment.fuels.bind_fixed(&mut producers);
        inputs.observe_fixed(ctx, &producers);
        families::visit_families(
            store,
            ctx,
            options,
            environment,
            |name| access.is_none_or(|a| recipe_unlocked(store, a, name)),
            |family| enumeration.probe_grades(ctx, &family, inputs),
        );
        grew = false;
        for &(id, s) in &thermal {
            let count = environment.fuels.choices(id).len();
            environment.fuels.compile(store, inputs, id, s);
            grew |= environment.fuels.choices(id).len() > count;
        }
    }
    environment.fuels.bind_fixed(fixed);
    inputs.observe_fixed(ctx, fixed);
}
