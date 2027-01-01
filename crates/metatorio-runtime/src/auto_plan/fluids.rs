//! Physical fuels are a machine choice, not an interchangeable number of joules.
//! The only extra temperature keys introduced here belong to the local plant.
use super::{existing::Indexed, *};
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, FluidHeatMechanic, Fuel, Location, energy::fluid_energy_bounds};
use metatorio_data::types::FluidEnergySource;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

mod boilers;
mod grades;
pub(crate) use grades::RemoteGrades;
mod inlet_limits;
mod inlets;
mod notices;
pub(crate) use inlet_limits::explain_inlets;
pub(crate) use notices::planning_notices;

type Grades = BTreeMap<String, BTreeSet<Temperature>>;

#[derive(Default)]
pub(crate) struct LocalInputs<'a> {
    pub(crate) placement: Option<Location>,
    pub(crate) instances: &'a [LocalActivity],
    // Only populated during the pre-pass for a parameterized inlet.
    // Such a process may accept the default or maximum grade, unlike
    // an extra intermediate heat converter.
    pub(super) process_fluids: BTreeSet<&'a str>,
    grades: Grades,
    // A range names useful endpoints for controllable devices but cannot
    // itself attest that either endpoint is supplied.
    requested: Grades,
    // Only explicit physical-column meters distinguish an otherwise
    // interchangeable chemical inlet from a locked one.
    measured: Grades,
    pub(super) heat_temperatures: Vec<f64>,
    abstract_balance: Vec<&'a DualVar>,
    retained: Vec<Indexed<'a, LocalActivity>>,
    pub(super) exclusions: super::existing::Exclusions<'a>,
}

impl<'a> LocalInputs<'a> {
    pub(super) fn process_grades(&self) -> impl Iterator<Item = (&str, Temperature)> {
        self.process_fluids.iter().flat_map(move |&name| {
            self.grades
                .get(name)
                .into_iter()
                .flatten()
                .map(move |&t| (name, t))
        })
    }

    /// A measurement is a request for an exact controllable grade, not a
    /// provider. It cannot authorize converters or supply on its own. Unlike
    /// balances, interval measurements match neither endpoint individually.
    pub(crate) fn requesting(mut self, measured: &[&DualVar]) -> Self {
        for key in measured {
            if let Some(heat) = key.get::<port::HeatAt>() {
                self.heat_temperatures.push(heat.temperature.0);
            } else if let Some(fluid) = key.get::<port::Fluid>() {
                include_grade(&mut self.measured, fluid);
            }
        }
        self
    }

    pub(crate) fn retained(&self) -> impl Iterator<Item = &LocalActivity> + Clone {
        self.retained.iter().map(Indexed::value)
    }

    pub(crate) fn disabled(&self) -> impl Iterator<Item = &LocalActivity> + Clone {
        self.exclusions.iter()
    }

    pub(crate) fn new(
        balances: impl Iterator<Item = &'a DualVar>,
        retained: impl Iterator<Item = &'a LocalActivity>,
    ) -> Self {
        let mut result = Self {
            retained: retained.map(Indexed::Borrowed).collect(),
            ..Default::default()
        };
        for key in balances {
            if let Some(heat) = key.get::<port::HeatAt>() {
                result.heat_temperatures.push(heat.temperature.0);
            } else if key.is::<port::FluidHeat>() || key.is::<port::FluidFuel>() {
                result.abstract_balance.push(key);
            } else if let Some(fluid) = key.get::<port::Fluid>() {
                let [lo, hi] = fluid.temperature;
                if lo < hi {
                    result
                        .requested
                        .entry(fluid.name.clone())
                        .or_default()
                        .extend([lo, hi]);
                } else {
                    include_grade(&mut result.grades, fluid);
                }
            }
        }
        result
    }

    // The same policy governs direct rows, packed aliases, fuel grades,
    // delayed pricing and quote windows at precisely one site.
    fn preserved(
        store: &'a PrototypeStore,
        balances: impl Iterator<Item = &'a DualVar>,
        rows: impl Iterator<Item = (bool, &'a LocalActivity)>,
    ) -> Self {
        let mut local = Self::new(balances, std::iter::empty());
        let disabled = rows.filter_map(|(enabled, mechanic)| {
            if enabled {
                local
                    .retained
                    .push(Indexed::physical(store, mechanic, false));
                None
            } else {
                Some(mechanic)
            }
        });
        local.exclusions = super::existing::Exclusions::new(store, disabled);
        local
    }

    pub(crate) fn filter_generated(&self, ctx: &Context<'_>, rows: &mut Vec<LocalActivity>) {
        if !self.exclusions.is_empty() {
            rows.retain(|m| self.exclusions.find(ctx, m).is_none());
        }
    }

    pub(crate) fn at(
        store: &'a PrototypeStore,
        u: &'a metatorio_factorio_project::FactoryFrame,
        here: Option<&Location>,
        preserve: bool,
    ) -> Self {
        let entries = if preserve {
            u.mechanics.as_slice()
        } else {
            &[]
        };
        let mut inputs = Self::preserved(
            store,
            u.balance_keys()
                .filter(|e| e.location.as_ref() == here && e.dimensions.is_empty())
                .map(|e| &e.flow),
            entries.iter().filter_map(|m| {
                let a = &m.mechanic.activity;
                (m.mechanic.location() == here).then_some((m.enabled, a))
            }),
        );
        inputs.placement = here.cloned();
        inputs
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
        self.abstract_balance
            .iter()
            .any(|key| accepts_abstract(source, key))
    }
}

fn accepts_abstract(source: &FluidEnergySource, key: &DualVar) -> bool {
    let filter = if source.burns_fluid() {
        key.get::<port::FluidFuel>().map(|fuel| &fuel.filter)
    } else {
        key.get::<port::FluidHeat>().map(|heat| &heat.filter)
    };
    filter.is_some_and(|filter| source.fluid_box.filter().is_none_or(|f| f == filter))
}

fn include_grade(grades: &mut Grades, fluid: &port::Fluid) {
    let [lo, hi] = fluid.temperature;
    if lo == hi {
        grades.entry(fluid.name.clone()).or_default().insert(lo);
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
        || (!s.scale_fluid_usage.unwrap_or(false) && s.fluid_box.filter().is_some())
    {
        return false;
    }
    let mut compatible = false;
    for (name, fluid) in store.matching_fluids(s.fluid_box.filter()) {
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

    // An empty fuel role requests automatic binding. A fixed selection
    // or an activity with no such role is already a complete column.
    fn bindings(&self, row: &LocalActivity) -> Option<&[Choice]> {
        let parts = row.components();
        if parts.fuel?.is_some() {
            return None;
        }
        self.0.get(&parts.machine?.id).map(Vec::as_slice)
    }

    fn set(row: &mut LocalActivity, choice: &Choice) {
        *row.fuel_mut().expect("bound fuel role") = choice.as_deref().cloned();
    }

    fn bind_fixed(&self, fixed: &mut Vec<LocalActivity>) {
        if self.0.is_empty() {
            return;
        }
        let mut extra = Vec::new();
        fixed.retain_mut(|m| {
            let Some(choices) = self.bindings(m) else {
                return true;
            };
            let Some((first, rest)) = choices.split_first() else {
                return false;
            };
            Self::set(m, first);
            for choice in rest {
                let mut other = m.clone();
                Self::set(&mut other, choice);
                extra.push(other);
            }
            true
        });
        fixed.append(&mut extra);
    }
}

/// Discover installed fuel consumers once. Chemical inlets depend only on
/// measurements. Sensible-heat inlets additionally need the local outlets.
pub(super) struct FuelSites<'a> {
    all: Vec<(&'a str, &'a FluidEnergySource)>,
    access: Option<&'a Accessibility>,
}

impl<'a> FuelSites<'a> {
    pub(super) fn collect(
        store: &'a PrototypeStore,
        options: &EnumerateOptions,
        access: Option<&'a Accessibility>,
        environment: &SurfaceEnvironment,
    ) -> Self {
        let all = store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| {
                let source = source(r)?;
                entity_available(r, options, environment)
                    .then_some((r.identity().name.as_str(), source))
            })
            .collect();
        Self { all, access }
    }

    pub(super) fn thermal(&self) -> bool {
        self.all.iter().any(|(_, s)| !s.burns_fluid())
    }

    pub(super) fn compile(
        &self,
        store: &PrototypeStore,
        inputs: &LocalInputs<'_>,
        fuels: &mut FuelCatalog,
    ) {
        for &(id, s) in &self.all {
            fuels.compile(store, inputs, id, s);
        }
    }

    pub(super) fn bind(
        self,
        ctx: &Context<'_>,
        options: &EnumerateOptions,
        environment: &mut SurfaceEnvironment,
        fixed: &mut Vec<LocalActivity>,
        inputs: &mut LocalInputs<'_>,
        enumeration: &mut Enumeration,
    ) -> Result<(), String> {
        let store = ctx.prototype;
        self.compile(store, inputs, &mut environment.fuels);
        let thermal = self.thermal();
        if thermal && let Some(site) = &mut environment.variants {
            site.cache_revisited_pairs();
        }

        // Only fuel-dependent columns need re-evaluation after another
        // supply appears. All other fixed activities contribute exactly
        // once, regardless of their kind. Apply exclusions after binding.
        let mut relays = Vec::new();
        for row in fixed.iter() {
            metatorio_tasks::check_cancelled()?;
            if environment.fuels.bindings(row).is_some() {
                relays.push(row);
            } else {
                inputs.observe_bound(ctx, row);
            }
        }
        loop {
            for &relay in &relays {
                metatorio_tasks::check_cancelled()?;
                let mut bound = relay.clone();
                for choice in environment.fuels.bindings(relay).expect("bound fuel role") {
                    FuelCatalog::set(&mut bound, choice);
                    inputs.observe_bound(ctx, &bound);
                }
            }
            if !thermal {
                break;
            }
            // Family probes use the same positive, enabled witnesses as
            // pricing. The number of possible temperature grades is finite.
            families::visit_families(store, ctx, options, environment, self.access, |family| {
                enumeration.probe_grades(ctx, &family, inputs)
            })?;
            metatorio_tasks::check_cancelled()?;
            let mut grew = false;
            for &(id, s) in &self.all {
                if s.burns_fluid() {
                    continue;
                }
                let count = environment.fuels.choices(id).len();
                environment.fuels.compile(store, inputs, id, s);
                grew |= environment.fuels.choices(id).len() > count;
            }
            if !grew {
                break;
            }
        }
        environment.fuels.bind_fixed(fixed);
        Ok(())
    }
}

#[test]
fn binding_distinct_fuel_grades_does_not_duplicate_the_boiler_selection() {
    let grades = [165, 500].map(|t| {
        Some(Arc::new(Fuel::Fluid {
            fluid: "steam".into(),
            temperature: Some(t.into()),
        }))
    });
    let catalog = FuelCatalog(HashMap::from([("heater".into(), grades.to_vec())]));
    let mut rows = vec![LocalActivity::boiler(metatorio_core::BoilerMechanic {
        boiler: "heater".into(),
        fluid: "water".into(),
        ..Default::default()
    })];
    catalog.bind_fixed(&mut rows);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].same_selection(&rows[1]));
    let [a, b] = [&rows[0], &rows[1]].map(LocalActivity::components);
    // Equal selections could still deep-copy the machine for every grade.
    assert!(std::ptr::eq(a.machine.unwrap(), b.machine.unwrap()));
    assert_eq!(a.fuel.unwrap().as_ref(), grades[0].as_deref());
    assert_eq!(b.fuel.unwrap().as_ref(), grades[1].as_deref());
}
