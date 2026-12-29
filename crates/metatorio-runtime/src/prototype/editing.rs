//! Small, locale-independent editing facts. They come from the same
//! components and slot arithmetic used to validate a committed edit.
//! A presentation plugin is never a source of physical limits.

use crate::MechanicKind;
use metatorio_core::modules::ModuleHost;
use metatorio_data::{
    BeaconComponent, BoilerComponent, BurnerGeneratorComponent, CraftingMachineComponent,
    FluidComponent, FusionGeneratorComponent, FusionReactorComponent, GeneratorComponent,
    MiningDrillComponent, ReactorComponent,
    store::{PrototypeGroup, PrototypeRecord, PrototypeStore},
    types::{BoilerMode, EnergySource},
};
use std::collections::BTreeMap;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorTarget {
    Device {
        kind: MechanicKind,
        /// Concrete selection for a configurable inlet. A fixed medium
        /// belongs to the machine and need not be copied into the row.
        fluid: Option<String>,
    },
    Beacon,
    Fluid,
}

impl EditorTarget {
    pub fn facts(self, store: &PrototypeStore, name: &str) -> Option<EditorFacts> {
        let (controls, record) = match self {
            Self::Device { kind, fluid } => (
                DeviceControls::read(store, kind, name, fluid.as_ref()),
                store.entity(name)?,
            ),
            Self::Beacon => (None, store.entity(name)?),
            Self::Fluid => (None, store.get(PrototypeGroup::Fluid, name)?),
        };
        Some(EditorFacts {
            controls,
            ..EditorFacts::read(store, record)
        })
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct EditorFacts {
    /// Only for a selected device in a production editor. Browser
    /// details, beacons and fluids have no local production layout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controls: Option<DeviceControls>,
    pub module_slots: Option<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub module_slots_by_quality: BTreeMap<String, usize>,
    pub uses_beacon_effects: Option<bool>,
    pub uses_module_effects: Option<bool>,
    pub machine_energy_source: Option<String>,
    pub burner_fuel_categories: Vec<String>,
    pub burns_fluid: Option<bool>,
    /// The fuel inlet is independent of a boiler's water inlet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_fluid_filter: Option<String>,
    pub heat_working_temperature: Option<f64>,
    pub boiler_mode: Option<String>,
    /// A default for a new flow only. Explicit intervals retain their identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fluid_temperature_range: Option<[metatorio_core::Temperature; 2]>,
}

pub fn fluid_temperature_range(fluid: &FluidComponent) -> Option<[metatorio_core::Temperature; 2]> {
    metatorio_core::Temperature::range([fluid.default_temperature, fluid.max_temperature()])
}

/// Physical inlets for the selected device, before binding to row values.
/// In particular, a fusion reactor has an electric load and an independent
/// item inlet. A burner generator gets fuel through a conversion instead.
#[derive(Debug, Clone, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct DeviceControls {
    pub fluid: bool,
    /// An empty working-fluid role inherits this name. It is separate
    /// from the fuel filter, even when both are present on one device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_fluid: Option<String>,
    /// Temperatures of the working port. The editor may report an
    /// impossible pair without losing the old values needed for repair.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working: Option<metatorio_core::energy::WorkingWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_error: Option<String>,
    /// The device consumes a fuel conversion, even without a direct inlet.
    pub converted_fuel: bool,
    pub input: bool,
    pub output: bool,
    pub heat: Option<f64>,
    pub fuel: Option<Inlet>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "lowercase")]
pub enum Inlet {
    Item,
    Fluid,
}

impl DeviceControls {
    fn read(
        store: &PrototypeStore,
        kind: MechanicKind,
        name: &str,
        fluid: Option<&String>,
    ) -> Option<Self> {
        let machine = metatorio_core::IdWithQuality::from(name);
        let mut fields = kind.defaults()?;
        fields.machine?;
        fields.machine = Some(&machine);
        if let Some(id) = fluid {
            fields.fluid?;
            fields.fluid = Some(id);
        }
        Some(Self::for_row(store, fields))
    }

    pub fn for_row(
        store: &PrototypeStore,
        fields: metatorio_core::mechanic::MechanicComponents<'_>,
    ) -> Self {
        use metatorio_core::mechanic::FuelSource;
        let limits = fields.temperature_fields(Some(store));
        let fuel = fields
            .fuel
            .and(fields.machine)
            .and_then(|machine| fields.kind.fuel_source(store, &machine.id))
            .map(|source| match source {
                FuelSource::Item(_) => Inlet::Item,
                FuelSource::Fluid(_) => Inlet::Fluid,
            });
        let (working, working_error) = match fields.working_window(store) {
            Ok(window) => (window, None),
            Err(error) => (None, Some(error.reason.to_owned())),
        };
        Self {
            working,
            working_error,
            fluid: fields.has_working_fluid(Some(store)),
            fixed_fluid: fields.inlet_filter(store).map(str::to_owned),
            converted_fuel: fields.converted_fuel(store).is_some(),
            input: limits.input.is_some(),
            output: limits.output.is_some(),
            heat: limits.heat.map(|(_, min)| min),
            fuel,
        }
    }
}

impl EditorFacts {
    fn source(&mut self, source: &EnergySource) {
        let kind = match source {
            EnergySource::Electric(_) => "electric",
            EnergySource::Burner(burner) => {
                self.burner_fuel_categories
                    .clone_from(&burner.fuel_categories);
                "burner"
            }
            EnergySource::Fluid(fluid) => {
                self.burns_fluid = Some(fluid.burns_fluid());
                self.fuel_fluid_filter.clone_from(&fluid.fluid_box.filter);
                "fluid"
            }
            EnergySource::Heat(_) => "heat",
            EnergySource::Void => "void",
        };
        self.machine_energy_source = Some(kind.into());
    }

    fn slots(&mut self, store: &PrototypeStore, host: ModuleHost<'_>) {
        let (base, bonus) = match host {
            ModuleHost::Crafting(m, _) => (m.module_slots, m.quality_affects_module_slots),
            ModuleHost::Drill(m) => (m.module_slots, m.quality_affects_module_slots),
            ModuleHost::Beacon(b) => (Some(b.module_slots), b.quality_affects_module_slots),
        };
        self.module_slots = base;
        if !matches!(host, ModuleHost::Beacon(_)) {
            let receiver = host.receiver();
            self.uses_beacon_effects = Some(receiver.is_none_or(|r| r.uses_beacon_effects));
            self.uses_module_effects = Some(receiver.is_none_or(|r| r.uses_module_effects));
        }
        if bonus {
            for quality in store.quality_order() {
                let slots = host.slots(store, quality);
                if slots != usize::from(base.unwrap_or(0)) {
                    self.module_slots_by_quality.insert(quality.clone(), slots);
                }
            }
        }
    }

    pub fn read(store: &PrototypeStore, record: PrototypeRecord<'_>) -> Self {
        let mut facts = Self::default();
        if record.group == PrototypeGroup::Fluid {
            facts.fluid_temperature_range = record
                .component::<FluidComponent>()
                .and_then(fluid_temperature_range);
            return facts;
        }
        if record.group != PrototypeGroup::Entity {
            return facts;
        }
        if let Some(m) = record.component::<CraftingMachineComponent>() {
            facts.source(&m.energy_source);
            facts.slots(store, ModuleHost::Crafting(m, None));
        }
        if let Some(m) = record.component::<MiningDrillComponent>() {
            facts.source(&m.energy_source);
            facts.slots(store, ModuleHost::Drill(m));
        }
        if let Some(b) = record.component::<BeaconComponent>() {
            facts.slots(store, ModuleHost::Beacon(b));
        }
        if let Some(g) = record.component::<GeneratorComponent>() {
            facts.burns_fluid = Some(g.burns_fluid);
        }
        if let Some(g) = record.component::<BurnerGeneratorComponent>() {
            facts.machine_energy_source = Some("burner".into());
            facts
                .burner_fuel_categories
                .clone_from(&g.burner.fuel_categories);
        }
        if let Some(b) = record.component::<BoilerComponent>() {
            facts.source(&b.energy_source);
            if let EnergySource::Heat(source) = &b.energy_source {
                facts.heat_working_temperature = Some(source.min_working_temperature);
            }
            facts.boiler_mode = Some(
                match b.mode() {
                    BoilerMode::OutputToSeparatePipe => "output-to-separate-pipe",
                    BoilerMode::HeatFluidInside => "heat-fluid-inside",
                }
                .into(),
            );
        }
        if let Some(r) = record.component::<ReactorComponent>() {
            facts.source(&r.energy_source);
        }
        if let Some(r) = record.component::<FusionReactorComponent>() {
            facts.machine_energy_source = Some("electric".into());
            facts
                .burner_fuel_categories
                .clone_from(&r.burner.fuel_categories);
        }
        if let Some(g) = record.component::<FusionGeneratorComponent>() {
            facts.burns_fluid = Some(g.burns_fluid);
        }
        facts
    }
}
