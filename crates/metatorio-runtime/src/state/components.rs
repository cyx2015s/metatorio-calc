//! Undoable, session-local data for host extensions. These components are
//! not project settings and cannot silently change a solver's inputs.
use super::*;
use metatorio_ecs::World;
pub use metatorio_ecs::{Entity, EntityMap};
use read::ReadSnapshot;

/// Opt in with a type owned by the extension. The orphan rules prevent
/// consumers from opting in built-in columns such as [Enabled] or [ChildOf].
///
/// Use value semantics. Interior mutation shared by Clone (e.g. Arc<Mutex<T>>)
/// also shares changes with older frames. Return a replacement from `remap`
/// if a local handle was renewed after deletion or an independent clone.
/// A link to a currently deleted entity stays stale, use World::get to test it.
///
/// ```compile_fail
/// use metatorio_runtime::state::{SessionComponent, Enabled};
/// impl SessionComponent for Enabled {}
/// ```
pub trait SessionComponent: Clone + PartialEq + Send + Sync + 'static {
    fn remap(&self, _map: &EntityMap) -> Option<Self> {
        None
    }
}

/// Write only the caller's component types. The World and all joins are
/// readable, but entity lifetime, stable IDs and solver inputs are protected.
pub struct ComponentEdit<'a> {
    world: &'a mut World,
    changed: bool,
}

impl ComponentEdit<'_> {
    pub fn world(&self) -> &World {
        self.world
    }
    fn check(&self, id: Entity) -> Result<(), RuntimeError> {
        if self.world.contains(id) {
            Ok(())
        } else {
            Err(RuntimeError::InvalidOperation(
                "扩展组件引用了已删除或其他工作区的实体",
            ))
        }
    }
    pub fn set<T: SessionComponent>(&mut self, id: Entity, value: T) -> Result<(), RuntimeError> {
        self.check(id)?;
        if self.world.get::<T>(id) != Some(&value) {
            self.world.insert_mapped(id, value, T::remap);
            self.changed = true;
        }
        Ok(())
    }
    pub fn remove<T: SessionComponent>(&mut self, id: Entity) -> Result<(), RuntimeError> {
        self.check(id)?;
        if self.world.get::<T>(id).is_some() {
            self.world.remove::<T>(id);
            self.changed = true;
        }
        Ok(())
    }
}

impl RuntimeState {
    /// Atomically attach or update session data on existing document entities.
    /// A stale base is rejected before invoking the extension. Only a successful
    /// edit publishes a new revision. It participates in the same history as
    /// document actions, without dirtying files or invalidating any solve.
    ///
    /// Use a registered setting for project data which must survive file I/O.
    pub fn edit_components(
        &mut self,
        base: &ReadSnapshot,
        label: &'static str,
        apply: impl FnOnce(&mut ComponentEdit<'_>) -> Result<(), RuntimeError>,
    ) -> Result<DispatchResult, RuntimeError> {
        if !base.is_current(self) {
            return Err(RuntimeError::InvalidOperation(
                "扩展编辑基于过期的工作区快照",
            ));
        }
        let mut edit = self.transaction();
        let mut batch = ComponentEdit {
            world: edit.ecs_mut(),
            changed: false,
        };
        apply(&mut batch)?;
        if !batch.changed {
            return edit.state.finish(Outcome::none());
        }
        edit.publish(label).finish(Outcome::meta_without_project())
    }
}
