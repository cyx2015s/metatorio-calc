//! Production roles on document entities. Cargo has the same Item as
//! local production and a direction in place of a local MechanicKind.
//! Located rows also have a metatorio_core::Location.
//! Only materialized document rows live in the World. The optimizer still
//! works directly with its native candidate representation.

use super::ChildOf;
use crate::{FactoryId, MechanicId, ProjectId};
#[cfg(test)]
use metatorio_core::LocalActivity;
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use metatorio_core::{Fuel, IdWithQuality, ModuleConfig};
use metatorio_ecs::{Entity, World};
use std::sync::{Arc, LazyLock};

mod edit;
pub(super) use edit::apply;

pub use metatorio_core::Transport;

/// Template previews have a real factory but no parent link on the temporary
/// row. Check the effective site without writing it onto the authored row.
pub(super) fn installation<'s>(
    store: &'s metatorio_data::store::PrototypeStore,
    world: &World,
    owner: Entity,
    key: Option<&metatorio_core::ProcessKey>,
    site: Option<&metatorio_core::Location>,
) -> Result<Option<&'s metatorio_core::process::FrozenProcess>, crate::RuntimeError> {
    let fallback = if site.is_none() && key.is_some() {
        world
            .get::<crate::FactoryEnvironment>(owner)
            .expect("factory environment")
            .default_location()
    } else {
        None
    };
    metatorio_core::expand::installation(store, key, site.or(fallback.as_ref()))
        .map_err(crate::RuntimeError::InvalidValue)
}

/// Other end of an orbital transfer. A row's own Location is its ground
/// endpoint; changing an item or direction does not redraw the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoPlatform(pub metatorio_core::Location);

/// A template identifies which components to attach when inserting a
/// local activity or transport. Committed rows are read from the World.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema, PartialEq, Eq,
)]
#[serde(untagged)]
pub enum ActivityKind {
    Local(MechanicKind),
    Cargo(Transport),
}

impl From<MechanicKind> for ActivityKind {
    fn from(kind: MechanicKind) -> Self {
        Self::Local(kind)
    }
}

impl From<Transport> for ActivityKind {
    fn from(direction: Transport) -> Self {
        Self::Cargo(direction)
    }
}

impl ActivityKind {
    /// An external operating point owns its complete device selection.
    /// A shipment starts with one concrete payload. Other local components
    /// can be filled in independently on an empty draft.
    pub fn required_selection(self) -> Option<crate::PrototypeRole> {
        use super::read::ReadContent;
        match self.initial()? {
            ReadContent::Local(row) => row.process.map(|_| crate::PrototypeRole::Process),
            ReadContent::Cargo(..) => Some(crate::PrototypeRole::Item),
        }
    }

    /// Share the exact initial roles between a first picker and insertion.
    /// A cargo's placeholder is never committed without a concrete item.
    pub fn initial(self) -> Option<super::read::ReadContent<'static>> {
        use super::read::ReadContent;
        static ITEM: LazyLock<IdWithQuality> = LazyLock::new(IdWithQuality::default);
        Some(match self {
            Self::Local(kind) => ReadContent::Local(kind.defaults()?),
            Self::Cargo(transport) => {
                ReadContent::Cargo(transport, &ITEM, metatorio_core::Location::shared_space())
            }
        })
    }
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
                && a.same_components::<CargoPlatform>(b)
                $(&& a.same_components::<$column>(b))+
        }

        /// Clear only the components owned by a local template when
        /// switching to cargo. Unrelated extension data stays attached.
        pub(super) fn clear_local(world: &mut World, entity: Entity) {
            world.remove::<MechanicKind>(entity);
            $( world.remove::<$column>(entity); )+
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

metatorio_core::production_roles!(world_roles);

#[cfg(test)]
mod tests;
