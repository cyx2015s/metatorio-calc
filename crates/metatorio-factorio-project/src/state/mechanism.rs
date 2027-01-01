//! Production roles on document entities. Placement and any second
//! inventory endpoint are independent of the selected work.
//! Only materialized document rows live in the World. The optimizer still
//! works directly with its native candidate representation.

use super::ChildOf;
#[cfg(test)]
use metatorio_core::LocalActivity;
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use metatorio_core::{Fuel, IdWithQuality, ModuleConfig};
use metatorio_ecs::{Entity, World};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use std::sync::{Arc, LazyLock};

mod edit;
pub(super) use edit::apply;

/// Trial rows do not yet have an owner link. Resolve their host against
/// the same factory as committed rows without pinning the default in the file.
pub(super) fn check_instance(
    store: &metatorio_data::store::PrototypeStore,
    world: &World,
    owner: Entity,
    row: MechanicComponents<'_>,
    site: Option<&metatorio_core::Location>,
) -> Result<(), metatorio_factorio_model::RuntimeError> {
    let default = if site.is_none() && row.process.is_some() {
        world
            .get::<metatorio_factorio_model::FactoryEnvironment>(owner)
            .expect("factory environment")
            .default_location()
    } else {
        None
    };
    metatorio_core::expand::validate_instance(store, row, site.or(default.as_ref()))
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)
}

/// Borrow one sparse column together with each row's stable address.
/// Includes disabled rows. Iteration order is not document order.
/// Different factories can have the same mechanic ID. A shared
/// component like [super::Enabled] also includes transport rows.
///
/// For joins that need the session entity use [World::iter] and
/// [World::reader] on the same read-only world.
pub fn rows<T: Send + Sync + 'static>(
    world: &World,
) -> impl Iterator<Item = (ProjectId, FactoryId, MechanicId, &T)> {
    let key = world.reader::<MechanicId>();
    let parent = world.reader::<ChildOf>();
    let project = world.reader::<ProjectId>();
    let scope_key = world.reader::<FactoryId>();
    world.iter::<T>().filter_map(move |(entity, value)| {
        let id = *key(entity)?;
        let scope = parent(entity)?.0;
        let owner = *project(parent(scope)?.0)?;
        let target = *scope_key(scope)?;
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

    /// A write to a neighbouring row can detach the page while this
    /// machine still owns the same complete module and beacon loadout.
    pub(super) fn shared_between(before: &World, after: &World, row: Entity) -> bool {
        before
            .get::<Self>(row)
            .zip(after.get::<Self>(row))
            .is_some_and(|(a, b)| Arc::ptr_eq(&a.0, &b.0))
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

// A module column uses the shared representation above. Other role
// columns are distinct newtypes even when their value types coincide.
macro_rules! column {
    (modules: InstalledModules($ty:ty)) => {};
    ($field:ident: $column:ident($ty:ty)) => {
        #[doc = concat!("Stored ", stringify!($field), " of a production row.")]
        #[derive(Clone, Debug, PartialEq)]
        pub struct $column($ty);
        impl $column {
            pub(super) fn new(value: $ty) -> Self {
                Self(value)
            }
            pub fn value(&self) -> &$ty {
                &self.0
            }
        }
    };
}

macro_rules! world_roles {
    (
        graded { $( $grade:ident: $g:ident, )+ }
        named { $( $name:ident: $n:ident, )+ }
        $( $class:ident { $( $slot:ident: $s:ident($ty:ty), )+ } )+
    ) => {
        columns! {
            $( $grade: $g(IdWithQuality), )+
            $( $name: $n(String), )+
            $( $( $slot: $s($ty), )+ )+
        }
    };
}

macro_rules! columns {
    ($( $field:ident: $column:ident($ty:ty), )+) => {
        $( column!($field: $column($ty)); )+

        /// Borrow installed roles without cloning the row or its module vectors.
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

        pub(super) fn same_columns(a: &World, b: &World) -> bool {
            a.same_components::<MechanicKind>(b)
                $(&& a.same_components::<$column>(b))+
        }

        /// Replace production roles only. Leave identity, location, enabled state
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

metatorio_core::production_roles!(world_roles);

#[cfg(test)]
mod tests;
