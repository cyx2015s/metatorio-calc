//! Production roles on document entities. Cargo has the same Item as
//! local production and a direction in place of a local MechanicKind.
//! Located rows also have a metatorio_core::Location.
//! Only materialized document rows live in the World. The optimizer still
//! works directly with its native candidate representation.

use super::ChildOf;
use crate::{FactoryId, MechanicId, ProjectId, UniverseId, analysis::AnalysisScope};
#[cfg(test)]
use metatorio_core::LocalActivity;
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use metatorio_core::{Fuel, IdWithQuality, ModuleConfig, Temperature};
use metatorio_ecs::{Entity, World};
use std::sync::{Arc, LazyLock};

mod edit;
pub(super) use edit::{apply, repair};

/// Direction of an orbital cargo row, independent of its item and location.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transport {
    RocketExport,
    OrbitalDrop,
}

/// Borrow one sparse column together with each row's stable address.
/// Includes disabled rows. Iteration order is not document order.
/// Both kinds of factory can have the same mechanic ID. A shared
/// component like [super::Enabled] also includes transport rows.
///
/// For joins that need the session entity use [World::iter] and
/// [World::reader] on the same read-only world.
pub fn rows<T: Send + Sync + 'static>(
    world: &World,
) -> impl Iterator<Item = (ProjectId, AnalysisScope, MechanicId, &T)> {
    let key = world.reader::<MechanicId>();
    let parent = world.reader::<ChildOf>();
    let project = world.reader::<ProjectId>();
    let factory = world.reader::<FactoryId>();
    let universe = world.reader::<UniverseId>();
    world.iter::<T>().filter_map(move |(entity, value)| {
        let id = *key(entity)?;
        let scope = parent(entity)?.0;
        let owner = *project(parent(scope)?.0)?;
        let target = match factory(scope) {
            Some(f) => AnalysisScope::Factory(*f),
            None => AnalysisScope::Universe(*universe(scope)?),
        };
        Some((owner, target, id, value))
    })
}

/// Share a module loadout across snapshots and duplicates. A World column
/// detaches in pages, but a single tower edit should only copy one loadout.
#[derive(Clone, Debug, PartialEq)]
pub struct InstalledModules(Arc<ModuleConfig>);

impl InstalledModules {
    pub fn value(&self) -> &ModuleConfig {
        &self.0
    }

    fn new(value: ModuleConfig) -> Self {
        static EMPTY: LazyLock<Arc<ModuleConfig>> = LazyLock::new(Default::default);
        if value.modules.is_empty() && value.beacons.is_empty() {
            Self(Arc::clone(&EMPTY))
        } else {
            Self(Arc::new(value))
        }
    }

    fn edit(&mut self) -> &mut ModuleConfig {
        Arc::make_mut(&mut self.0)
    }
}

// Different meanings of IdWithQuality (or String, Option<Temperature>, ...) must
// never address the same column. Associate each role with its concrete
// column once. This layer does not know which kinds use that column.
macro_rules! columns {
    ($( $field:ident: $column:ident $(($ty:ty))? ),+ $(,)?) => {
        $( $(
            #[doc = concat!("Stored ", stringify!($field), " of a production row.")]
            #[derive(Clone, Debug, PartialEq)]
            pub struct $column($ty);
            impl $column {
                pub(super) fn new(value: $ty) -> Self { Self(value) }
                pub fn value(&self) -> &$ty { &self.0 }
            }
        )? )+

        /// Borrow installed roles without cloning the row or its module
        /// vectors. A stale handle or a cargo row has no local components.
        pub(super) fn query(world: &World, entity: Entity) -> Option<MechanicComponents<'_>> {
            reader(world)(entity)
        }

        /// Bind each role once for a bulk scan; entity generation checks
        /// still occur on every lookup, just as for a single row.
        pub(super) fn reader<'a>(world: &'a World)
            -> impl Fn(Entity) -> Option<MechanicComponents<'a>> + 'a
        {
            let kind = world.reader::<MechanicKind>();
            $( let $field = world.reader::<$column>(); )+
            move |entity| Some(MechanicComponents {
                kind: *kind(entity)?,
                $( $field: $field(entity).map($column::value), )+
            })
        }

        // Compare the role columns themselves. This also covers the shared
        // item role on cargo rows, which have no local MechanicKind.
        pub(super) fn same_columns(a: &World, b: &World) -> bool {
            a.same_components::<MechanicKind>(b)
                && a.same_components::<Transport>(b)
                $(&& a.same_components::<$column>(b))+
        }

        /// Replace local roles only. Leave identity, location, enabled state
        /// and independently registered components on the same entity.
        pub(super) fn write_components(
            world: &mut World,
            entity: Entity,
            data: MechanicComponents<'_>,
        ) {
            let previous = world.get::<MechanicKind>(entity).copied();
            if previous != Some(data.kind) {
                world.insert(entity, data.kind);
            }
            $(
                if let Some(v) = data.$field {
                    if previous.is_none()
                        || world.get::<$column>(entity).is_none_or(|old| old.value() != v)
                    {
                        world.insert(entity, $column::new(v.clone()));
                    }
                } else if previous.is_some() {
                    world.remove::<$column>(entity);
                }
            )+
        }

    };
}

#[cfg(test)]
fn write(world: &mut World, entity: Entity, value: &LocalActivity) {
    write_components(world, entity, value.components());
}

columns! {
    machine: Machine(IdWithQuality),
    recipe: Recipe(IdWithQuality),
    modules: InstalledModules,
    fuel: FuelSlot(Option<Fuel>),
    item: Item(IdWithQuality),
    accumulator: Accumulator(IdWithQuality),
    fluid: Fluid(String),
    input: InputTemperature(Option<Temperature>),
    output: OutputTemperature(Option<Temperature>),
    heat: HeatTemperature(Option<f64>),
    neighbours: Neighbours(Option<u8>),
    tile: Tile(String),
    resource: Resource(String),
    launch: Launch(metatorio_core::LaunchChoice),
    process: Process(metatorio_core::ProcessKey),
}

#[cfg(test)]
mod tests;
