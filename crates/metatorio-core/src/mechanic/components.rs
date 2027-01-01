//! Local production is a set of typed roles. Document entities own those
//! roles as separate columns. A frozen row shares its fixed selection with
//! sibling loadouts and exposes the same view without a file-format visit.
//! Only the decoder dispatches on the historical record names.

use super::*;
use crate::ProcessMechanic;
use metatorio_data::BoilerComponent;
use metatorio_data::store::PrototypeRecord;
use metatorio_data::store::PrototypeStore;
use metatorio_data::types::BoilerMode;
use metatorio_data::types::{BurnerEnergySource, FluidEnergySource};
use metatorio_data::{BurnerGeneratorComponent, FusionReactorComponent};
use std::sync::Arc;

// One structural declaration in both directions. No `..` on the native
// payloads: even a new *optional* field must get a role before this compiles.
// The assignments below contain no prototype, edit or execution policy.
macro_rules! define_mechanics {
    (
        roles { $( $slot:ident: $ty:ty ),+ $(,)? }
        $( $(#[$attr:meta])* $kind:ident($record:ident as $borrow:ident) { $( $native:ident: $role:ident ),+ $(; $( $opt:ident: $optional:ident ),+ )? } ),+
        $(,)?
    ) => {
        // File tags are private to this codec. In particular no reader,
        // planner or provider can dispatch on an obsolete file variant.
        impl<'de> Deserialize<'de> for LocalActivity {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(tag = "type", rename_all = "kebab-case")]
                enum Mechanic {
                    $( $kind($record), )+
                    #[serde(rename = "tile-extract")]
                    OldIntake(crate::process::offshore::Choice),
                }
                Ok(match Mechanic::deserialize(d)? {
$( Mechanic::$kind(record) => Self::$borrow(record), )+
                    Mechanic::OldIntake(choice) => choice.into(),
                })
            }
        }

        impl Serialize for LocalActivity {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeMap;
                let row = self.components();
                let mut file = s.serialize_map(None)?;
                file.serialize_entry("type", &row.kind)?;
                match row.kind {
                    $( MechanicKind::$kind => {
                        $( write_field!(file, row, $native, $role); )+
                        $( $( if let Some(value) = row.$optional {
                            file.serialize_entry(stringify!($opt), value)?;
                        } )+ )?
                    }, )+
                    MechanicKind::Unsupported => return Err(serde::ser::Error::custom("unsupported production layout")),
                }
                file.end()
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

            #[inline]
            pub fn conversion(self) -> Option<ConversionInput> {
                match self {
                    $( Self::$kind => operands::$kind::INPUT, )+
                    Self::Unsupported => None,
                }
            }

            #[inline]
            fn source(self, entity: PrototypeRecord<'_>) -> Option<&EnergySource> {
                match self {
                    $( Self::$kind => operands::$kind::source(entity), )+
                    Self::Unsupported => None,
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

            pub fn default_activity(self) -> Option<LocalActivity> {
                self.defaults()?.to_activity()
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
        pub struct ComponentValues {
            #[serde(rename = "type")]
            pub kind: MechanicKind,
            $(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $slot: Option<$ty>,
            )+
        }

        impl ComponentValues {
            /// Sparse editor keys, including automatic and inherited values.
            /// No catalog lookup or serialization of a placeholder choice.
            pub fn component_names(&self) -> impl Iterator<Item = &'static str> {
                [$( self.$slot.as_ref().map(|_| stringify!($slot)), )+]
                    .into_iter().flatten()
            }

            pub fn empty(kind: MechanicKind) -> Self {
                Self { kind, $( $slot: None, )+ }
            }
        }

        impl MechanicComponents<'_> {
            pub fn values(self) -> ComponentValues {
                ComponentValues { kind: self.kind, $( $slot: self.$slot.cloned(), )+ }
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
                        $( $( $optional:v.$opt.as_ref(), )+ )?
                        ..Default::default()
                    }
                }
            )+
        }

        impl LocalActivity {
            $(
                #[inline]
                pub fn $borrow(record: $record) -> Self {
                    let $record { $( $native, )+ $( $( $opt, )+ )? } = record;
                    Self::pack(ComponentValues {
                        $( $role: Some($native), )+
                        $( $( $optional:$opt, )+ )?
                        ..ComponentValues::empty(MechanicKind::$kind)
                    })
                }
            )+
        }


        // The native operations receive *only* their named inputs. The
        // borrowed structs are stack views, never a second source of data.
        // In particular a handler cannot silently read an unrelated role
        // or supply a default for a missing column.
        pub(crate) mod operands {
            use super::*;
            #[allow(non_camel_case_types)]
            mod role {
                use super::*;
                $( pub(super) type $slot = $ty; )+
            }
            $(
                #[derive(Clone, Copy)]
                pub(crate) struct $kind<'a> {
                    $( pub $role: &'a role::$role, )+
                    $( $( pub $optional:Option<&'a role::$optional>, )+ )?
                }
                impl<'a> $kind<'a> {
                    #[inline]
                    pub(crate) fn bind(mut row: MechanicComponents<'a>) -> Option<Self> {
                        if row.kind != MechanicKind::$kind { return None; }
                        let inputs = Self {
                            $( $role: row.$role.take()?, )+
                            $( $( $optional:row.$optional.take(), )+ )?
                        };
                        row.empty().then_some(inputs)
                    }
                }
            )+
        }

        impl MechanicComponents<'_> {
            #[inline]
            fn empty(self) -> bool {
                $( self.$slot.is_none() )&&+
            }

            /// Presence is checked even for an explicit null (automatic)
            /// or zero. Neither is the same as an absent component.
            #[inline]
            pub fn valid_shape(self) -> bool {
                match self.kind {
                    $( MechanicKind::$kind => operands::$kind::bind(self).is_some(), )+
                    MechanicKind::Unsupported => false,
                }
            }

            /// One lowering for the net LP column and the gross port ledger.
            /// Adding a native shape requires its typed operation to exist.
            #[inline]
            pub(crate) fn operate<A: crate::temp_flow::ActivityFlow>(
                self, ctx: &crate::Context,
            ) -> Option<crate::expand::Output<A>> {
                match self.kind {
                    $( MechanicKind::$kind => operands::$kind::bind(self)?.expand(ctx), )+
                    MechanicKind::Unsupported => None,
                }
            }

            #[inline]
            pub(crate) fn handling_area(self, store: &PrototypeStore) -> f64 {
                match self.kind {
                    $( MechanicKind::$kind => operands::$kind::bind(self).expect("validated operation").handling_area(store), )+
                    MechanicKind::Unsupported => unreachable!("unsupported operation"),
                }
            }

            /// Refuse a missing role or a stale component from a previous
            /// kind. Never substitute a default or silently discard a field.
            pub fn to_activity(self) -> Option<LocalActivity> {
                self.valid_shape().then(|| LocalActivity::pack(self.values()))
            }
        }
    };
}

// Match the one optional key historically omitted from boiler records.
// Other nulls, including automatic fuel, are explicitly written.
macro_rules! write_field {
    ($file:ident, $row:ident, heat_temperature, heat) => {
        if let Some(value) = $row.heat.copied().flatten() {
            $file.serialize_entry("heat_temperature", &value)?;
        }
    };
    ($file:ident, $row:ident, $native:ident, $role:ident) => {
        $file.serialize_entry(
            stringify!($native),
            $row.$role.expect("checked local activity"),
        )?;
    };
}

// Vary loadouts independently of the activity they are installed on.
// The planner can share a single immutable selection across every ordinal
// in a family. This storage decision never changes role availability.
macro_rules! storage {
    (
        selection { $( $fixed:ident: $fty:ty ),+ $(,)? }
        loadout { $( $config:ident: $cty:ty ),+ $(,)? }
        $( $layouts:tt )+
    ) => {
        #[derive(Debug, Clone, PartialEq)]
        struct Selection {
            kind: MechanicKind,
            $( $fixed: Option<$fty>, )+
        }

        /// A complete, owned production choice. Shape is checked at creation;
        /// edits can change role values but cannot add or remove a slot.
        #[derive(Debug, Clone, PartialEq)]
        pub struct LocalActivity {
            selection: Arc<Selection>,
            $( $config: Option<$cty>, )+
        }

        impl LocalActivity {
            #[inline]
            fn pack(values: ComponentValues) -> Self {
                Self {
                    selection: Arc::new(Selection {
                        kind: values.kind,
                        $( $fixed: values.$fixed, )+
                    }),
                    $( $config: values.$config, )+
                }
            }

            #[inline]
            pub fn kind(&self) -> MechanicKind {
                self.selection.kind
            }

            #[inline]
            pub fn components(&self) -> MechanicComponents<'_> {
                MechanicComponents {
                    kind: self.kind(),
                    $( $fixed: self.selection.$fixed.as_ref(), )+
                    $( $config: self.$config.as_ref(), )+
                }
            }

            pub fn components_mut(&mut self) -> MechanicComponentsMut<'_> {
                let selection = Arc::make_mut(&mut self.selection);
                MechanicComponentsMut {
                    $( $fixed: selection.$fixed.as_mut(), )+
                    $( $config: self.$config.as_mut(), )+
                }
            }

            /// Compare the fixed selection before applying equipment effects.
            /// The exact modules, towers and fuel remain the caller's choice.
            pub fn same_selection(&self, other: &Self) -> bool {
                self.selection == other.selection
            }

            /// Resolve a family witness without copying its machine and work.
            #[inline]
            pub fn with_loadout(&self, $( $config: $cty ),+) -> Option<Self> {
                $( self.$config.as_ref()?; )+
                Some(Self {
                    selection: Arc::clone(&self.selection),
                    $( $config: Some($config), )+
                })
            }
        }

        define_mechanics! {
            roles { $( $fixed: $fty, )+ $( $config: $cty, )+ }
            $( $layouts )+
        }
    };
}

impl LocalActivity {
    #[inline]
    pub fn modules_mut(&mut self) -> Option<&mut ModuleConfig> {
        self.modules.as_mut()
    }

    #[inline]
    pub fn fuel_mut(&mut self) -> Option<&mut Option<Fuel>> {
        self.fuel.as_mut()
    }
}

// Native roles are independent of the layouts below. A typed role is
// defined here exactly once, even when several roles carry the same type.
// The editor and document crates consume the same declaration. It contains
// no UI, validation, or storage policy.
#[doc(hidden)]
#[macro_export]
macro_rules! production_roles {
    ($emit:ident $($args:tt)*) => {
        $emit! {
            graded {
                machine: Machine,
                recipe: Recipe,
                item: Item,
                accumulator: Accumulator,
            }
            named {
                fluid: Fluid,
                tile: Tile,
                resource: Resource,
            }
            fixed {
                input: InputTemperature(Option<$crate::Temperature>),
                output: OutputTemperature(Option<$crate::Temperature>),
                heat: HeatTemperature(Option<f64>),
                neighbours: Neighbours(Option<u8>),
                launch: Launch($crate::LaunchChoice),
                process: Process($crate::ProcessKey),
                peer: Peer($crate::Location),
            }
            loadout {
                modules: InstalledModules($crate::ModuleConfig),
                fuel: FuelSlot(Option<$crate::Fuel>),
            }
            $($args)*
        }
    };
}

// A prototype can carry a quality independently of whether it is active.
// Include dormant components when checking a proposed quality ceiling.
macro_rules! native_roles {
    (
        graded { $( $grade:ident: $g:ident, )+ }
        named { $( $name:ident: $n:ident, )+ }
        fixed { $( $field:ident: $f:ident($ty:ty), )+ }
        loadout { $( $slot:ident: $s:ident($st:ty), )+ }
        $( $layouts:tt )+
    ) => {
        storage! {
            selection {
                $( $grade: IdWithQuality, )+
                $( $name: String, )+
                $( $field: $ty, )+
            }
            loadout { $( $slot: $st, )+ }
            $( $layouts )+
        }

        /// Prototype references for physics, pricing and quality checks.
        /// Beacons and storage are not additional primary machines.
        #[derive(Clone, Copy, Default)]
        pub struct MechanicRefs<'a> {
            $( pub $grade: Option<&'a IdWithQuality>, )+
            pub modules: Option<&'a ModuleConfig>,
            pub fuel: Option<&'a Fuel>,
            pub silo: Option<&'a str>,
            pub process: Option<&'a crate::ProcessKey>,
            pub tile: Option<&'a String>,
        }

        impl<'a> MechanicComponents<'a> {
            #[inline]
            pub fn references(self) -> MechanicRefs<'a> {
                MechanicRefs {
                    $( $grade: self.$grade, )+
                    modules: self.modules,
                    fuel: self.fuel.and_then(Option::as_ref),
                    silo: self.launch.and_then(LaunchChoice::silo),
                    process: self.process,
                    tile: self.tile,
                }
            }
        }

        impl<'a> MechanicRefs<'a> {
            /// Explicit fields only. The materials of a selected process
            /// are owned by the active catalog, even at zero net demand.
            pub fn quality_ids(self) -> impl Iterator<Item = &'a IdWithQuality> {
                let fuel = match self.fuel {
                    Some(Fuel::Item { item }) => Some(item),
                    _ => None,
                };
                [$( self.$grade, )+ fuel]
                    .into_iter()
                    .flatten()
                    .chain(self.modules.into_iter().flat_map(ModuleConfig::quality_ids))
            }
        }
    };
}

// Native field on the left, shared component role on the right.
production_roles! {
    native_roles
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
    Process(ProcessMechanic as process) { process: process; machine: machine, tile: tile, item: item, peer: peer, input: input },
}

impl<'a> MechanicComponents<'a> {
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
        self.fluid.is_some() && self.device(store).burner_generator().is_none()
    }

    /// Some machines draw category energy from a separate fuel conversion.
    /// This is independent of both the working medium and a direct fuel slot.
    pub fn converted_fuel<'s>(self, store: &'s PrototypeStore) -> Option<&'s [String]> {
        Some(&self.burner_generator(store)?.burner.fuel_categories)
    }

    pub fn burner_generator(self, store: &PrototypeStore) -> Option<&BurnerGeneratorComponent> {
        self.device(Some(store)).burner_generator()
    }

    /// Positive evidence that this equipment cannot take a direct fuel.
    /// No catalog or missing prototype is not evidence. A fusion reactor's
    /// primary electric source does not describe its separate burner.
    pub fn excludes_fuel(self, store: &PrototypeStore) -> bool {
        self.fuel.is_some()
            && self.device(Some(store)).source().is_some_and(|source| {
                !matches!(source, EnergySource::Burner(_) | EnergySource::Fluid(_))
            })
    }

    /// Whether a retained fluid fuel can expose a temperature field even
    /// without a catalog. The presence of a fuel slot alone is insufficient.
    pub fn allows_fluid_fuel(self) -> bool {
        self.fuel.is_some() && !self.kind.dedicated_burner()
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
    fn dedicated_burner(self) -> bool {
        self == Self::FusionReactor
    }

    pub fn fuel_source<'a>(
        self,
        store: &'a PrototypeStore,
        machine: &str,
    ) -> Option<FuelSource<'a>> {
        let record = store.entity(machine)?;
        if self.dedicated_burner() {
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
    fn burner_generator(&self) -> Option<&'a BurnerGeneratorComponent> {
        if self.kind != MechanicKind::Generator {
            return None;
        }
        self.record?.component()
    }

    fn source(&self) -> Option<&'a EnergySource> {
        self.kind.source(self.record?)
    }

    fn temperatures<I, H>(
        &self,
        input: Option<I>,
        output: Option<I>,
        heat: Option<H>,
        fluid_fuel: Option<(&str, I)>,
    ) -> TemperatureSlots<I, H> {
        let source = self.source();
        let input = input.filter(|_| self.burner_generator().is_none());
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
            if self.kind.dedicated_burner() {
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

impl LocalActivity {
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
