//! Undoable, session-local data for host extensions. These components are
//! not project settings and cannot silently change a solver's inputs.
use super::*;
use metatorio_ecs::World;
pub use metatorio_ecs::{Entity, EntityMap};
use read::ReadSnapshot;
use std::any::TypeId;

/// Opt in with a type owned by the extension. The orphan rules prevent
/// consumers from opting in built-in columns such as [Enabled] or [ChildOf].
///
/// Use value semantics. Interior mutation shared by Clone (e.g. Arc<Mutex<T>>)
/// also shares changes with older frames. Return a replacement from `remap`
/// if a local handle was renewed after deletion or an independent clone.
/// A link to a currently deleted entity stays stale, use World::get to test it.
///
/// ```compile_fail,E0117
/// use metatorio_factorio_project::state::{SessionComponent, Enabled};
/// impl SessionComponent for Enabled {}
/// ```
pub trait SessionComponent: Clone + PartialEq + Send + Sync + 'static {
    fn remap(&self, _map: &EntityMap) -> Option<Self> {
        None
    }
}

type ChangedKey = fn(&World, &World, Entity) -> bool;

fn changed<T: SessionComponent>(before: &World, after: &World, id: Entity) -> bool {
    before.get::<T>(id) != after.get::<T>(id)
}

/// Write only the caller's component types. The World and all joins are
/// readable, but entity lifetime, stable IDs and solver inputs are protected.
pub struct ComponentEdit<'a> {
    world: &'a mut World,
    touched: HashMap<(TypeId, Entity), ChangedKey>,
}

impl ComponentEdit<'_> {
    /// A private project will either be published as a group or discarded.
    /// Its workspace root never moves to the receiving application.
    pub(super) fn stage(
        w: &mut World,
        root: Entity,
        apply: impl FnOnce(&mut ComponentEdit<'_>) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let mut batch = ComponentEdit {
            world: w,
            touched: HashMap::new(),
        };
        apply(&mut batch)?;
        if batch.touched.keys().any(|(_, e)| *e == root) {
            return Err(RuntimeError::InvalidOperation("草稿只能标记项目及其子实体"));
        }
        Ok(())
    }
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
            self.touched.insert((TypeId::of::<T>(), id), changed::<T>);
        }
        Ok(())
    }
    pub fn remove<T: SessionComponent>(&mut self, id: Entity) -> Result<(), RuntimeError> {
        self.check(id)?;
        if self.world.get::<T>(id).is_some() {
            self.world.remove::<T>(id);
            self.touched.insert((TypeId::of::<T>(), id), changed::<T>);
        }
        Ok(())
    }
}

impl RuntimeState {
    /// Atomically attach or update session data on existing document entities.
    /// A stale base is rejected before invoking the extension. Only a successful
    /// edit with a net change publishes a new revision. It participates in the same history as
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
            touched: HashMap::new(),
        };
        apply(&mut batch)?;
        // A batch can undo its own writes. Compare only the final values
        // of the touched keys before committing a new history branch.
        let mut changed = batch
            .touched
            .iter()
            .filter_map(|(&(_, id), compare)| compare(base.world(), batch.world, id).then_some(id));
        let Some(first) = changed.next() else {
            return edit.state.finish(Outcome::none());
        };
        let owner = |mut e| loop {
            if let Some(project) = batch.world.get::<ProjectId>(e) {
                break Some(*project);
            }
            let Some(parent) = batch.world.get::<world::ChildOf>(e) else {
                break None;
            };
            e = parent.0;
        };
        // Do not split a plugin's atomic transaction across project tabs.
        let effect = match owner(first) {
            Some(p) if changed.all(|id| owner(id) == Some(p)) => history::Effect::Edit(p),
            _ => history::Effect::Joint,
        };
        edit.publish(label, history::Delta::Session, effect)
            .finish(Outcome::meta_without_project())
    }
}
