//! Candidate identity at one site under its current settings. Never use
//! this to decide whether a document changed. Inherited choices stay
//! inherited and dormant selections remain available after a move.
use super::{MechanicComponents, MechanicKind};
use crate::Context;
use metatorio_data::{
    BoilerComponent, FluidComponent, FusionGeneratorComponent, GeneratorComponent, Temperature,
    store::{PrototypeGroup, PrototypeStore},
    types::BoilerMode,
};

enum Inlet<'s> {
    Boiler(&'s BoilerComponent),
    Generator(&'s GeneratorComponent),
}

impl<'s> Inlet<'s> {
    fn fixed(&self) -> Option<&'s String> {
        match self {
            Self::Boiler(b) => &b.fluid_box,
            Self::Generator(g) => &g.fluid_box,
        }
        .filter
        .as_ref()
        .filter(|v| !v.is_empty())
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

impl MechanicComponents<'_> {
    fn working_inlet<'s>(self, store: &'s PrototypeStore) -> Option<Inlet<'s>> {
        let machine = store.entity(&self.machine?.id)?;
        match self.kind {
            MechanicKind::Generator => Some(Inlet::Generator(machine.component()?)),
            MechanicKind::Boiler => Some(Inlet::Boiler(machine.component()?)),
            _ => None,
        }
    }

    pub fn inlet_filter<'s>(self, store: &'s PrototypeStore) -> Option<&'s str> {
        self.working_inlet(store)?.fixed().map(String::as_str)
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
        match self.kind {
            MechanicKind::Reactor | MechanicKind::FusionReactor => {
                let Some(machine) = self.machine else {
                    return false;
                };
                let Some(device) = store.entity(&machine.id) else {
                    return false;
                };
                let compatible = match self.kind {
                    MechanicKind::Reactor => device
                        .component::<metatorio_data::ReactorComponent>()
                        .is_some(),
                    _ => device
                        .component::<metatorio_data::FusionReactorComponent>()
                        .is_some(),
                };
                if !compatible {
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
            MechanicKind::Solar => {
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
            MechanicKind::FusionGenerator => {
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
            MechanicKind::Generator | MechanicKind::Boiler => {}
            _ => return false,
        }
        let Some(inlet) = self.working_inlet(store) else {
            return false;
        };
        if let Some(fixed) = inlet.fixed() {
            for row in [&mut a, &mut b] {
                if row.fluid.is_some_and(String::is_empty) {
                    row.fluid = Some(fixed);
                }
            }
        }
        if a.fluid != b.fluid {
            return false;
        }
        if a.input != b.input || a.output != b.output {
            let Some(fluid) = a
                .fluid
                .and_then(|name| store.get(PrototypeGroup::Fluid, name))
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
