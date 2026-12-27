//! Local production roles of a document entity. Owning scope, row ID,
//! order, enablement and location are managed independently by the caller.
//! Only materialized document rows live in the World. The optimizer still
//! works directly with its native candidate representation.

use super::ChildOf;
use crate::{FactoryId, MechanicId, ProjectId, UniverseId, analysis::AnalysisScope};
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use metatorio_core::{Fuel, IdWithQuality, Mechanic, ModuleConfig};
use metatorio_ecs::{Entity, World};
use std::sync::{Arc, LazyLock};

mod edit;
pub(super) use edit::{apply, repair};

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

// Different meanings of IdWithQuality (or String, Option<i32>, ...) must
// never address the same column. Associate each role with its concrete
// column once. This layer does not know which kinds use that column.
macro_rules! columns {
    ($( $field:ident: $column:ident $(($ty:ty))? ),+ $(,)?) => {
        $( $(
            #[doc = concat!("Stored ", stringify!($field), " of a local production mechanism.")]
            #[derive(Clone, Debug, PartialEq)]
            pub struct $column($ty);
            impl $column {
                fn new(value: $ty) -> Self { Self(value) }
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

        pub(super) fn write(world: &mut World, entity: Entity, value: &Mechanic) {
            let data = value.components();
            let previous = world.get::<MechanicKind>(entity).copied();
            if previous!=Some(data.kind) { world.insert(entity,data.kind); }
            let switching = previous.is_some_and(|old| old != data.kind);
            $(
                if let Some(v) = data.$field {
                    if previous.is_none() || world.get::<$column>(entity).is_none_or(|old| old.value() != v) {
                        world.insert(entity, $column::new(v.clone()));
                    }
                } else if switching {
                    world.remove::<$column>(entity);
                }
            )+
        }

        /// Detach production without destroying the entity, e.g. on a switch
        /// to a transport row. Normal deletion uses World::despawn.
        pub(super) fn clear(world: &mut World, entity: Entity) {
            if world.remove::<MechanicKind>(entity).is_some() {
                $( world.remove::<$column>(entity); )+
            }
        }
    };
}

columns! {
    machine: Machine(IdWithQuality),
    recipe: Recipe(IdWithQuality),
    modules: InstalledModules,
    fuel: FuelSlot(Option<Fuel>),
    item: Item(IdWithQuality),
    accumulator: Accumulator(IdWithQuality),
    fluid: Fluid(String),
    input: InputTemperature(Option<i32>),
    output: OutputTemperature(Option<i32>),
    heat: HeatTemperature(Option<f64>),
    neighbours: Neighbours(Option<u8>),
    tile: Tile(String),
    resource: Resource(String),
    weight_mode: WeightMode(bool),
}

/// Called only for an existing local production row. A broken internal
/// composition must never yield a plausible but incomplete project file.
pub(super) fn read(world: &World, entity: Entity) -> Mechanic {
    query(world, entity)
        .and_then(MechanicComponents::to_mechanic)
        .expect("inconsistent local production components")
}

#[cfg(test)]
mod tests;
