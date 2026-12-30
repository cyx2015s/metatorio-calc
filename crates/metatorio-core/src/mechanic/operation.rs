//! Candidate identity at one site under its current settings. Never use
//! this to decide whether a document changed. Inherited choices stay
//! inherited and dormant selections remain available after a move.
use super::{MechanicComponents, operands};
use crate::{
    Context,
    energy::{GeneratorWindow, WorkingWindow},
};
use metatorio_data::{
    BoilerComponent, FluidComponent, FusionGeneratorComponent, GeneratorComponent, Temperature,
    store::{PrototypeGroup, PrototypeRecord, PrototypeStore},
    types::BoilerMode,
};

/// Intrinsic restrictions on a stand-alone transformation. A valid input
/// need not be available on this surface, at this temperature or technology.
/// Catalogues, planners and editors consume the same physical predicate.
#[derive(Clone, Copy)]
pub struct ConversionInput {
    pub group: PrototypeGroup,
    pub tag: &'static str,
    pub(crate) check: fn(PrototypeRecord<'_>) -> Result<(), &'static str>,
}

impl ConversionInput {
    pub fn check(self, record: PrototypeRecord<'_>) -> Result<(), &'static str> {
        if record.group != self.group {
            return Err("原型类别与转换入口不符");
        }
        (self.check)(record)
    }
}

/// The codec binds typed inputs, then calls the same native operation with
/// either a sparse net accumulator or a physical ledger. Compiled processes
/// implement this contract once for *all* third-party definitions.
pub(crate) trait Operation: Sized {
    const INPUT: Option<ConversionInput> = None;

    fn expand<A: crate::temp_flow::ActivityFlow>(
        self,
        ctx: &Context,
    ) -> Option<crate::expand::Output<A>>;

    /// Area estimate only when no physical equipment slot exists.
    fn handling_area(self, _store: &PrototypeStore) -> f64 {
        crate::expand::ESTIMATED_EQUIPMENT_AREA
    }

    /// Direct configurable fuel source, independent of working fluid
    /// and of dedicated secondary burners.
    fn source(_entity: PrototypeRecord<'_>) -> Option<&metatorio_data::types::EnergySource> {
        None
    }
}

#[derive(Clone, Copy)]
enum Inlet<'s> {
    Boiler(&'s BoilerComponent),
    Generator(&'s GeneratorComponent),
}

impl<'s> Inlet<'s> {
    fn fixed(self) -> Option<&'s str> {
        match self {
            Self::Boiler(b) => &b.fluid_box,
            Self::Generator(g) => &g.fluid_box,
        }
        .filter()
    }

    // Partial catalogs can describe the shape of a port without giving
    // the device a throughput. Keep those drafts editable by filter.
    fn has_throughput(self) -> bool {
        match self {
            Self::Boiler(b) => b.energy_consumption.amount > 0.,
            Self::Generator(g) => g.fluid_usage_per_tick > 0.,
        }
    }

    fn accepts(self, store: &PrototypeStore, name: &str, fluid: &FluidComponent) -> bool {
        if self.fixed().is_some_and(|id| name != id) {
            return false;
        }
        if !self.has_throughput() {
            return true;
        }
        match self {
            Self::Boiler(b) => WorkingWindow::boiler(store, b, fluid).is_ok(),
            Self::Generator(g) => GeneratorWindow::new(g, name, fluid).is_some(),
        }
    }

    // Compare settings, never net flow vectors. For example an unrestricted
    // chemical inlet is an interval, even if it admits the default grade.
    fn defaults(&self, fluid: &FluidComponent) -> (Option<Temperature>, Option<Temperature>) {
        let mut inlet = Temperature::new(fluid.default_temperature);
        let mut outlet = None;
        match self {
            Self::Boiler(b) if b.mode() == BoilerMode::HeatFluidInside => {
                let [_, hi] =
                    fluid.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature);
                outlet = Temperature::new(hi);
            }
            Self::Generator(g) => {
                let bounds =
                    fluid.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature);
                inlet = crate::energy::fluid_inlet(fluid, bounds, g.burns_fluid, None)
                    .and_then(|[lo, hi]| (lo == hi).then_some(lo));
            }
            _ => {}
        }
        (inlet, outlet)
    }
}

/// An unpinned chemical port requests the whole physical interval. A
/// catalog with no such grades cannot supply a column, but this is not
/// a contradictory temperature setting in the document.
#[derive(Debug, Clone, Copy)]
pub struct WorkingConflict {
    pub reason: &'static str,
    pub unpinned: bool,
}

impl<'a> MechanicComponents<'a> {
    /// A stand-alone supplier of solid fuel. A fuel slot on a device,
    /// launch cargo and a planting seed have different physical roles.
    #[inline]
    pub fn solid_fuel_input(self) -> Option<&'a crate::IdWithQuality> {
        Some(operands::ItemFuel::bind(self)?.item)
    }

    /// Emissions outside the burner's fuel multiplier. A fusion machine's
    /// electric load is added *after* the quality-scaled plasma operation.
    /// Do not infer this second source just from the machine prototype.
    #[inline]
    pub fn auxiliary_emissions<'s>(
        self,
        store: &'s PrototypeStore,
    ) -> Option<&'s std::collections::BTreeMap<String, f64>> {
        let device = operands::FusionReactor::bind(self)?.machine;
        let reactor = store
            .entity(&device.id)?
            .component::<metatorio_data::FusionReactorComponent>()?;
        Some(&reactor.energy_source.emissions_per_minute)
    }
}

impl MechanicComponents<'_> {
    fn working_inlet<'s>(self, store: &'s PrototypeStore) -> Option<Inlet<'s>> {
        self.fluid?;
        let machine = store.entity(&self.machine?.id)?;
        machine
            .component()
            .map(Inlet::Boiler)
            .or_else(|| machine.component().map(Inlet::Generator))
    }

    pub fn inlet_filter<'s>(self, store: &'s PrototypeStore) -> Option<&'s str> {
        self.working_inlet(store)?.fixed()
    }

    /// None means the port imposes no known name constraint. An empty
    /// iterator means no installed carrier admits a physical operating point.
    pub fn working_fluids<'s>(
        self,
        store: &'s PrototypeStore,
    ) -> Option<impl Iterator<Item = &'s str> + use<'s>> {
        let inlet = self.working_inlet(store)?;
        if !inlet.has_throughput() && inlet.fixed().is_none() {
            return None;
        }
        Some(
            store
                .matching_fluids(inlet.fixed())
                .filter_map(move |(name, f)| inlet.accepts(store, name, f).then_some(name)),
        )
    }

    /// A single manual choice uses the same test without scanning a
    /// catalog. The name establishes a carrier even for an open, unrated
    /// generator. Auto discovery has no such witness and needs a rating.
    pub fn accepts_working_fluid(self, store: &PrototypeStore, name: &str) -> bool {
        self.working_inlet(store).is_none_or(|inlet| {
            store
                .get(PrototypeGroup::Fluid, name)
                .and_then(|r| r.component::<FluidComponent>())
                .is_some_and(|fluid| inlet.accepts(store, name, fluid))
        })
    }

    /// Resolve the operational interval once the machine and medium
    /// are known. Drafts and archived partial prototypes remain editable.
    /// Never use a fuel inlet or a turbine's power rating as a bound.
    pub fn working_window(
        self,
        store: &PrototypeStore,
    ) -> Result<Option<WorkingWindow>, WorkingConflict> {
        if self.input.is_none() {
            return Ok(None);
        }
        let fluid = |name: &str| {
            store
                .get(PrototypeGroup::Fluid, name)
                .and_then(|r| r.component::<FluidComponent>())
        };
        let inlet = |f: &FluidComponent, min: Option<f64>, max: Option<f64>, burns: bool| {
            WorkingWindow::inlet(f, f.input_bounds(min, max), burns).ok_or(WorkingConflict {
                reason: "没有有效入口温区",
                unpinned: burns && self.input == Some(&None),
            })
        };
        if operands::FusionGenerator::bind(self).is_some() {
            let Some(g) = self
                .machine
                .and_then(|id| store.entity(&id.id))
                .and_then(|r| r.component::<FusionGeneratorComponent>())
            else {
                return Ok(None);
            };
            let Some(f) = g.input_fluid_box.filter.as_deref().and_then(fluid) else {
                return Ok(None);
            };
            return inlet(
                f,
                g.minimum_input_temperature,
                g.maximum_input_temperature,
                g.burns_fluid,
            )
            .map(Some);
        }
        let Some(port) = self.working_inlet(store).filter(|p| p.has_throughput()) else {
            return Ok(None);
        };
        let Some(f) = port
            .fixed()
            .or_else(|| self.fluid.map(String::as_str))
            .and_then(fluid)
        else {
            return Ok(None);
        };
        match port {
            Inlet::Boiler(b) => {
                WorkingWindow::boiler(store, b, f).map_err(|reason| WorkingConflict {
                    reason,
                    unpinned: false,
                })
            }
            Inlet::Generator(g) => inlet(
                f,
                g.minimum_input_temperature,
                g.maximum_input_temperature,
                g.burns_fluid,
            ),
        }
        .map(Some)
    }

    /// Compare the effective choices, never the net coefficients or cost.
    /// Keep exact equality as the common path for priced equipment families.
    pub fn same_operation(self, other: MechanicComponents<'_>, ctx: &Context<'_>) -> bool {
        if self == other {
            return true;
        }
        if self.kind != other.kind || self.machine != other.machine {
            return false;
        }
        let store = ctx.prototype;
        let (mut a, mut b) = (self, other);
        if let (Some(left), Some(right), Some(device)) = (self.modules, other.modules, self.machine)
        {
            // Ignore only unplaced slots. Distinct physical inventories with
            // identical aggregate effects are still different operations.
            a.modules = None;
            b.modules = None;
            return a == b && left.same_installed(right, store, &device.id);
        }
        if self.neighbours.is_some() {
            let Some(machine) = self.machine else {
                return false;
            };
            let Some(device) = store.entity(&machine.id) else {
                return false;
            };
            if !((operands::Reactor::bind(self).is_some()
                && device
                    .component::<metatorio_data::ReactorComponent>()
                    .is_some())
                || (operands::FusionReactor::bind(self).is_some()
                    && device
                        .component::<metatorio_data::FusionReactorComponent>()
                        .is_some()))
            {
                return false;
            }
            let default = Some(metatorio_data::fusion::reactor_neighbours(
                &ctx.game.reactor_neighbours,
                &machine.id,
            ));
            for row in [&mut a, &mut b] {
                if row.neighbours == Some(&default) {
                    row.neighbours = Some(&None);
                }
            }
            return a == b;
        }
        if self.accumulator.is_some() {
            // Different cells with identical capacity are still different
            // equipment. Only a panel with no storage load at this site
            // can ignore the cell slot entirely.
            if crate::expand::solar_balance_components(ctx, self)
                .is_some_and(|p| p.average_power > 0. && p.surplus_per_cycle == 0.)
            {
                a.accumulator = b.accumulator;
            }
            return a == b;
        }
        if operands::FusionGenerator::bind(self).is_some() {
            let Some(default) = self.fusion_inlet_default(store) else {
                return false;
            };
            for row in [&mut a, &mut b] {
                if row.input == Some(&Some(default)) {
                    row.input = Some(&None);
                }
            }
            return a == b;
        }
        let Some(inlet) = self.working_inlet(store) else {
            return false;
        };
        let (Some(left), Some(right)) = (a.fluid.take(), b.fluid.take()) else {
            return false;
        };
        // An explicit name and an empty setting can agree only when
        // the device itself fixes the carrier.
        let fixed = inlet.fixed().unwrap_or("");
        let left = if left.is_empty() { fixed } else { left };
        let right = if right.is_empty() { fixed } else { right };
        if left != right {
            return false;
        }
        // The same boiler layout can retain an outlet or heat grade that
        // this prototype cannot use. Resolve the active slots before
        // comparing defaults. Only the borrowed comparison views change.
        if a.output != b.output || a.heat != b.heat {
            let active = self.temperature_fields(Some(store));
            if active.output.is_none() && a.output.is_some() && b.output.is_some() {
                a.output = b.output;
            }
            if active.heat.is_none() && a.heat.is_some() && b.heat.is_some() {
                a.heat = b.heat;
            }
        }
        if a.input != b.input || a.output != b.output {
            let Some(fluid) = store
                .get(PrototypeGroup::Fluid, left)
                .and_then(|r| r.component::<FluidComponent>())
            else {
                return false;
            };
            let (input, output) = inlet.defaults(fluid);
            for row in [&mut a, &mut b] {
                if row.input == Some(&input) {
                    row.input = Some(&None);
                }
                if row.output == Some(&output) {
                    row.output = Some(&None);
                }
            }
        }
        a == b
    }

    fn fusion_inlet_default(self, store: &PrototypeStore) -> Option<Temperature> {
        let g = store
            .entity(&self.machine?.id)?
            .component::<FusionGeneratorComponent>()?;
        let name = g.input_fluid_box.filter.as_deref()?;
        let fluid = store
            .get(PrototypeGroup::Fluid, name)?
            .component::<FluidComponent>()?;
        let bounds = fluid.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature);
        let [lo, hi] = crate::energy::fluid_inlet(fluid, bounds, g.burns_fluid, None)?;
        (lo == hi).then_some(lo)
    }
}
