//! Borrowed roles shared by native activities and the editable document.
//!
//! The wire format is still the original tagged enum. A row in a component
//! store can borrow the same roles, then materialize one native value at the
//! boundary where a solver or serializer needs ownership.

use super::*;
use crate::{ProcessKey, ProcessMechanic};
use metatorio_data::store::PrototypeRecord;
use metatorio_data::store::PrototypeStore;
use metatorio_data::types::BoilerMode;
use metatorio_data::types::{BurnerEnergySource, FluidEnergySource};
use metatorio_data::{
    BoilerComponent, CraftingMachineComponent, MiningDrillComponent, ReactorComponent,
};
use metatorio_data::{BurnerGeneratorComponent, FusionReactorComponent};

// One structural declaration in both directions. No `..` on the native
// payloads: even a new *optional* field must get a role before this compiles.
// The assignments below contain no prototype, edit or execution policy.
macro_rules! define_mechanics {
    (
        roles { $( $slot:ident: $ty:ty ),+ $(,)? }
        $( $(#[$attr:meta])* $kind:ident($record:ident) { $( $native:ident: $role:ident ),+ } ),+
        $(,)?
    ) => {
        #[non_exhaustive]
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(tag = "type", rename_all = "kebab-case")]
        pub enum Mechanic {
            $( $kind($record), )+
        }

        // Migrate legacy file records before they can enter the World.
        // The old tag is never a selectable, exported or matchable kind.
        impl<'de> Deserialize<'de> for Mechanic {
            fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error>{
                #[derive(Deserialize)]
                #[serde(tag="type", rename_all="kebab-case")]
                enum Record {
                    $( $kind($record), )+
                    #[serde(rename="tile-extract")]
                    OldIntake(crate::process::offshore::Choice),
                }
                Ok(match Record::deserialize(deserializer)? {
                    $( Record::$kind(record)=>Self::$kind(record), )+
                    Record::OldIntake(choice)=>choice.into(),
                })
            }
        }

        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "kebab-case")]
        pub enum MechanicKind {
            $( $(#[$attr])* $kind, )+
            Unsupported,
        }

        impl MechanicKind {
            pub const ALL: [Self; [$(Self::$kind),+].len()] = [$(Self::$kind),+];

            pub fn of(value: &Mechanic) -> Self {
                match value {
                    $( Mechanic::$kind(_) => Self::$kind, )+
                }
            }

            pub fn default_mechanic(self) -> Option<Mechanic> {
                match self {
                    $( Self::$kind => Some(Mechanic::$kind(Default::default())), )+
                    Self::Unsupported => None,
                }
            }
        }

        /// Presence is independent of the value. In particular, a fuel
        /// slot holding None requests automatic fuel. A missing slot cannot.
        #[derive(Debug, Clone, Copy, Default, PartialEq)]
        pub struct MechanicComponents<'a> {
            pub kind: MechanicKind,
            $( pub $slot: Option<&'a $ty>, )+
        }

        /// Disjoint borrows of the fields owned by one native value.
        #[derive(Default)]
        pub struct MechanicComponentsMut<'a> {
            $( pub $slot: Option<&'a mut $ty>, )+
        }

        impl Mechanic {
            #[inline]
            pub fn components(&self) -> MechanicComponents<'_> {
                match self {
                    $( Self::$kind(v) => MechanicComponents {
                        kind: MechanicKind::$kind,
                        $( $role: Some(&v.$native), )+
                        ..Default::default()
                    }, )+
                }
            }

            pub fn components_mut(&mut self) -> MechanicComponentsMut<'_> {
                match self {
                    $( Self::$kind($record { $( $native ),+ }) => MechanicComponentsMut {
                        $( $role: Some($native), )+
                        ..Default::default()
                    }, )+
                }
            }
        }

        impl MechanicComponents<'_> {
            /// Refuse a missing role or a stale component from a previous
            /// kind. Never substitute a default or silently discard a field.
            pub fn to_mechanic(mut self) -> Option<Mechanic> {
                let value = match self.kind {
                    $( MechanicKind::$kind => Mechanic::$kind($record {
                        $( $native: self.$role.take()?.clone(), )+
                    }), )+
                    MechanicKind::Unsupported => return None,
                };
                ($( self.$slot.is_none() )&&+).then_some(value)
            }
        }
    };
}

// Preserve variant order: it is also the stable order of committed rows.
// Native field on the left, shared component role on the right.
define_mechanics! {
    roles {
        machine: IdWithQuality,
        recipe: IdWithQuality,
        modules: ModuleConfig,
        fuel: Option<Fuel>,
        item: IdWithQuality,
        accumulator: IdWithQuality,
        fluid: String,
        input: Option<Temperature>,
        output: Option<Temperature>,
        heat: Option<f64>,
        neighbours: Option<u8>,
        tile: String,
        resource: String,
        launch: LaunchChoice,
        process: ProcessKey,
    }
    #[default]
    Recipe(RecipeMechanic) {
        recipe: recipe, machine: machine, module_config: modules, fuel: fuel
    },
    Mining(MiningMechanic) {
        resource: resource, machine: machine, module_config: modules, fuel: fuel
    },
    Spoil(SpoilMechanic) { item: item },
    Plant(PlantMechanic) { seed: item },
    ItemFuel(ItemFuelMechanic) { item: item },
    ItemLaunch(ItemLaunchMechanic) { item: item, launch: launch },
    Generator(GeneratorMechanic) { generator: machine, fluid: fluid, temperature: input },
    Boiler(BoilerMechanic) {
        boiler: machine, fluid: fluid, temperature: input,
        output_temperature: output, heat_temperature: heat, fuel: fuel
    },
    Reactor(ReactorMechanic) { reactor: machine, neighbours: neighbours, fuel: fuel },
    FusionReactor(FusionReactorMechanic) { reactor: machine, neighbours: neighbours, fuel: fuel },
    FusionGenerator(FusionGeneratorMechanic) { generator: machine, temperature: input },
    Solar(SolarMechanic) { solar_panel: machine, accumulator: accumulator },
    FluidFuel(FluidFuelMechanic) { fluid: fluid },
    FluidHeat(FluidHeatMechanic) { fluid: fluid, temperature: input },
    TileDispose(TileDisposeMechanic) { tile: tile, item: item },
    VirtualScience(VirtualScienceMechanic) { item: item },
    Process(ProcessMechanic) { machine: machine, process: process },
}

/// References chosen on one document entry. The primary machine is the one
/// counted by a continuous activity. Beacons and accumulators can contribute
/// to cost and heating, but are not additional instances of that machine.
/// No prototype lookup, allocation or second copy of the document is needed.
#[derive(Clone, Copy, Default)]
pub struct MechanicRefs<'a> {
    pub machine: Option<&'a IdWithQuality>,
    pub recipe: Option<&'a IdWithQuality>,
    pub modules: Option<&'a ModuleConfig>,
    pub fuel: Option<&'a Fuel>,
    pub item: Option<&'a IdWithQuality>,
    pub accumulator: Option<&'a IdWithQuality>,
    pub silo: Option<&'a str>,
}

impl<'a> MechanicRefs<'a> {
    /// Include explicitly selected items even when a setting disables their
    /// contribution to the current LP. A subsequent plan can enable them again.
    pub fn quality_ids(self) -> impl Iterator<Item = &'a IdWithQuality> {
        let fuel = match self.fuel {
            Some(Fuel::Item { item }) => Some(item),
            _ => None,
        };
        [self.machine, self.recipe, self.item, self.accumulator, fuel]
            .into_iter()
            .flatten()
            .chain(self.modules.into_iter().flat_map(ModuleConfig::quality_ids))
    }
}

impl<'a> MechanicComponents<'a> {
    /// The narrow view used by expansion, pricing and quality checks.
    #[inline]
    pub fn references(self) -> MechanicRefs<'a> {
        MechanicRefs {
            machine: self.machine,
            recipe: self.recipe,
            modules: self.modules,
            fuel: self.fuel.and_then(Option::as_ref),
            item: self.item,
            accumulator: self.accumulator,
            silo: self.launch.and_then(LaunchChoice::silo),
        }
    }

    fn device<'p>(self, store: Option<&'p PrototypeStore>) -> Device<'p> {
        Device {
            kind: self.kind,
            record: self.machine.and_then(|m| store?.entity(&m.id)),
        }
    }

    pub fn temperature_fields(self, store: Option<&PrototypeStore>) -> TemperatureView<'a> {
        let fluid = match self.fuel {
            Some(Some(Fuel::Fluid { fluid, temperature })) => Some((fluid.as_str(), temperature)),
            _ => None,
        };
        self.device(store)
            .temperatures(self.input, self.output, self.heat, fluid)
    }
}

/// Inlet accepting a manually chosen fuel, independent of the current
/// choice. A fusion reactor has both electric power and a separate burner.
pub enum FuelSource<'a> {
    Item(&'a BurnerEnergySource),
    Fluid(&'a FluidEnergySource),
}

impl MechanicKind {
    pub fn fuel_source<'a>(
        self,
        store: &'a PrototypeStore,
        machine: &str,
    ) -> Option<FuelSource<'a>> {
        let record = store.entity(machine)?;
        if self == Self::FusionReactor {
            return Some(FuelSource::Item(
                &record.component::<FusionReactorComponent>()?.burner,
            ));
        }
        let device = Device {
            kind: self,
            record: Some(record),
        };
        match device.source()? {
            EnergySource::Burner(source) => Some(FuelSource::Item(source)),
            EnergySource::Fluid(source) => Some(FuelSource::Fluid(source)),
            _ => None,
        }
    }
}

/// Temperature roles exposed for this particular machine and prototype.
/// A present slot containing None explicitly requests default behaviour.
pub struct TemperatureSlots<I, H> {
    pub input: Option<I>,
    pub output: Option<I>,
    pub fuel: Option<I>,
    /// Heat networks carry a separate exclusive lower bound.
    pub heat: Option<(H, f64)>,
}

pub type TemperatureView<'a> = TemperatureSlots<&'a Option<Temperature>, &'a Option<f64>>;
pub type TemperatureFields<'a> = TemperatureSlots<&'a mut Option<Temperature>, &'a mut Option<f64>>;

impl<I, H> Default for TemperatureSlots<I, H> {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            fuel: None,
            heat: None,
        }
    }
}

// An energy source belongs to the active prototype, never the saved row.
// In particular, missing prototype data must not prevent editing a draft.
struct Device<'a> {
    kind: MechanicKind,
    record: Option<PrototypeRecord<'a>>,
}

impl<'a> Device<'a> {
    fn source(&self) -> Option<&'a EnergySource> {
        let record = self.record?;
        Some(match self.kind {
            MechanicKind::Recipe => {
                &record
                    .component::<CraftingMachineComponent>()?
                    .energy_source
            }
            MechanicKind::Mining => &record.component::<MiningDrillComponent>()?.energy_source,
            MechanicKind::Reactor => &record.component::<ReactorComponent>()?.energy_source,
            MechanicKind::Boiler => &record.component::<BoilerComponent>()?.energy_source,
            _ => return None,
        })
    }

    fn temperatures<I, H>(
        &self,
        input: Option<I>,
        output: Option<I>,
        heat: Option<H>,
        fluid_fuel: Option<(&str, I)>,
    ) -> TemperatureSlots<I, H> {
        let source = self.source();
        let input = input.filter(|_| {
            self.kind != MechanicKind::Generator
                || !self
                    .record
                    .is_some_and(|r| r.component::<BurnerGeneratorComponent>().is_some())
        });
        let output = output.filter(|_| {
            self.record
                .and_then(|r| r.component::<BoilerComponent>())
                .is_none_or(|b| b.mode() == BoilerMode::HeatFluidInside)
        });
        let heat = heat.and_then(|t| match source {
            Some(EnergySource::Heat(h)) => Some((t, h.min_working_temperature.max(15.))),
            None => Some((t, 15.)),
            _ => None,
        });
        let fuel = fluid_fuel.and_then(|(fluid, t)| {
            // Fusion reactors use a burner. Their plasma temperature is
            // derived from neighbours and is never an editable fuel value.
            if self.kind == MechanicKind::FusionReactor {
                return None;
            }
            match source {
                None => Some(t),
                Some(EnergySource::Fluid(s))
                    if s.fluid_box
                        .filter
                        .as_deref()
                        .is_none_or(|f| f.is_empty() || f == fluid) =>
                {
                    Some(t)
                }
                _ => None,
            }
        });
        TemperatureSlots {
            input,
            output,
            fuel,
            heat,
        }
    }
}

impl Mechanic {
    #[inline]
    pub fn references(&self) -> MechanicRefs<'_> {
        self.components().references()
    }

    pub fn temperature_fields(&self, store: Option<&PrototypeStore>) -> TemperatureView<'_> {
        self.components().temperature_fields(store)
    }

    /// Resolve the same roles for an edit without making a second copy of
    /// the fuel temperature or any of the other document fields.
    pub fn temperature_fields_mut(
        &mut self,
        store: Option<&PrototypeStore>,
    ) -> TemperatureFields<'_> {
        let device = self.components().device(store);
        let fields = self.components_mut();
        let fluid = match fields.fuel {
            Some(Some(Fuel::Fluid { fluid, temperature })) => Some((fluid.as_str(), temperature)),
            _ => None,
        };
        device.temperatures(fields.input, fields.output, fields.heat, fluid)
    }
}
