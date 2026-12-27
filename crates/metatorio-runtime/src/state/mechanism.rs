//! Local production roles of a document entity. Owning scope, row ID,
//! order, enablement and location are managed independently by the caller.
//! Only materialized document rows live in the World. The optimizer still
//! works directly with its native candidate representation.

use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use metatorio_core::{Fuel, IdWithQuality, Mechanic, ModuleConfig};
use metatorio_ecs::{Entity, World};

// Different meanings of IdWithQuality (or String, Option<i32>, ...) must
// never address the same column. Associate each role with its concrete
// column once. This layer does not know which kinds use that column.
macro_rules! columns {
    ($( $field:ident: $column:ident($ty:ty) ),+ $(,)?) => {
        $( pub(super) struct $column(pub(super) $ty); )+

        /// Borrow installed roles without cloning the row or its module
        /// vectors. A stale handle or a cargo row has no local components.
        pub(super) fn query(world: &World, entity: Entity) -> Option<MechanicComponents<'_>> {
            Some(MechanicComponents {
                kind: *world.get::<MechanicKind>(entity)?,
                $( $field: world.get::<$column>(entity).map(|v| &v.0), )+
            })
        }

        pub(super) fn write(world: &mut World, entity: Entity, value: &Mechanic) {
            let data = value.components();
            let previous = world.insert(entity, data.kind);
            let switching = previous.is_some_and(|old| old != data.kind);
            $(
                if let Some(v) = data.$field {
                    if previous.is_none() || world.get::<$column>(entity).is_none_or(|old| old.0 != *v) {
                        world.insert(entity, $column(v.clone()));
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
    modules: InstalledModules(ModuleConfig),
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
