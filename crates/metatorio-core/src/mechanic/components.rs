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
        $( $(#[$attr:meta])* $kind:ident($record:ident as $borrow:ident) { $( $native:ident: $role:ident ),+ } ),+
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

            /// Defaults for a new row. Bind each concrete role once, without
            /// materializing a tagged file record on the editor path.
            pub fn defaults(self) -> Option<MechanicComponents<'static>> {
                match self {
                    $( Self::$kind => {
                        static DEFAULT: std::sync::LazyLock<$record> =
                            std::sync::LazyLock::new(Default::default);
                        Some(MechanicComponents::$borrow(&DEFAULT))
                    }, )+
                    Self::Unsupported => None,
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

        /// A sparse, read-only snapshot for editors without World access.
        /// The outer option is the presence bit. In particular, serializing
        /// Some(None) MUST keep the property with its explicit null value.
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        pub struct ComponentValues<K> {
            #[serde(rename = "type")]
            pub kind: K,
            $(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $slot: Option<$ty>,
            )+
        }

        impl<K> ComponentValues<K> {
            pub fn empty(kind: K) -> Self {
                Self { kind, $( $slot: None, )+ }
            }
        }

        impl MechanicComponents<'_> {
            pub fn values<K: From<MechanicKind>>(self) -> ComponentValues<K> {
                ComponentValues { kind: self.kind.into(), $( $slot: self.$slot.cloned(), )+ }
            }
        }

        /// Disjoint borrows of the fields owned by one native value.
        #[derive(Default)]
        pub struct MechanicComponentsMut<'a> {
            $( pub $slot: Option<&'a mut $ty>, )+
        }

        impl<'a> MechanicComponents<'a> {
            $(
                #[inline]
                pub fn $borrow(v: &'a $record) -> Self {
                    Self {
                        kind: MechanicKind::$kind,
                        $( $role: Some(&v.$native), )+
                        ..Default::default()
                    }
                }
            )+
        }

        impl Mechanic {
            #[inline]
            pub fn components(&self) -> MechanicComponents<'_> {
                match self {
                    $( Self::$kind(v) => MechanicComponents::$borrow(v), )+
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
            /// Presence is checked even for an explicit null (automatic)
            /// or zero. Neither is the same as an absent component.
            #[inline]
            pub fn valid_shape(mut self) -> bool {
                match self.kind {
                    $( MechanicKind::$kind => {
                        $( if self.$role.take().is_none() { return false; } )+
                    }, )+
                    MechanicKind::Unsupported => return false,
                }
                $( self.$slot.is_none() )&&+
            }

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
    Recipe(RecipeMechanic as recipe) {
        recipe: recipe, machine: machine, module_config: modules, fuel: fuel
    },
    Mining(MiningMechanic as mining) {
        resource: resource, machine: machine, module_config: modules, fuel: fuel
    },
    Spoil(SpoilMechanic as spoil) { item: item },
    Plant(PlantMechanic as plant) { seed: item },
    ItemFuel(ItemFuelMechanic as item_fuel) { item: item },
    ItemLaunch(ItemLaunchMechanic as item_launch) { item: item, launch: launch },
    Generator(GeneratorMechanic as generator) { generator: machine, fluid: fluid, temperature: input },
    Boiler(BoilerMechanic as boiler) {
        boiler: machine, fluid: fluid, temperature: input,
        output_temperature: output, heat_temperature: heat, fuel: fuel
    },
    Reactor(ReactorMechanic as reactor) { reactor: machine, neighbours: neighbours, fuel: fuel },
    FusionReactor(FusionReactorMechanic as fusion_reactor) { reactor: machine, neighbours: neighbours, fuel: fuel },
    FusionGenerator(FusionGeneratorMechanic as fusion_generator) { generator: machine, temperature: input },
    Solar(SolarMechanic as solar) { solar_panel: machine, accumulator: accumulator },
    FluidFuel(FluidFuelMechanic as fluid_fuel) { fluid: fluid },
    FluidHeat(FluidHeatMechanic as fluid_heat) { fluid: fluid, temperature: input },
    TileDispose(TileDisposeMechanic as tile_dispose) { tile: tile, item: item },
    VirtualScience(VirtualScienceMechanic as virtual_science) { item: item },
    Process(ProcessMechanic as process) { machine: machine, process: process },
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

    /// A solid-fuel generator shares a layout with a fluid generator.
    /// Neither an empty fluid name nor a default temperature proves there
    /// is a working-fluid inlet on the installed entity.
    pub fn has_working_fluid(self, store: Option<&PrototypeStore>) -> bool {
        self.fluid.is_some() && !self.device(store).burner_generator()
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
    fn burner_generator(&self) -> bool {
        self.kind == MechanicKind::Generator
            && self
                .record
                .is_some_and(|r| r.component::<BurnerGeneratorComponent>().is_some())
    }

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
        let input = input.filter(|_| !self.burner_generator());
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
