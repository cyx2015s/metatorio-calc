//! Catalog-dependent equality for candidate identity. Never use it to
//! decide whether a document changed. Blank choices remain blank on disk.
use super::{MechanicComponents, MechanicKind};
use metatorio_data::{
    BoilerComponent, FluidComponent, GeneratorComponent, Temperature,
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

    /// Structural equality is sufficient in the hot path. Only look up a
    /// device for two rows that may differ in an implicit inlet or endpoint.
    pub fn same_operation(self, other: MechanicComponents<'_>, store: &PrototypeStore) -> bool {
        if self == other {
            return true;
        }
        if self.kind != other.kind || self.fluid.is_none() || self.machine != other.machine {
            return false;
        }
        let Some(inlet) = self.working_inlet(store) else {
            return false;
        };
        let (mut a, mut b) = (self, other);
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
}
