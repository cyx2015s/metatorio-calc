//! Replay an edit while other projects have advanced independently.
use super::*;

/// A row revived by an earlier undo may have moved to another slot.
/// Follow the persistent key under its actual parent in that case.
fn current(live: &DocumentWorld, cursor: &DocumentWorld, id: Entity) -> Option<Entity> {
    if let Some(now) = live.w.counterpart(&cursor.w, id) {
        return Some(now);
    }
    if id == cursor.root {
        return Some(live.root);
    }
    let parent = current(live, cursor, cursor.w.get::<ChildOf>(id)?.0)?;
    fn child<K: Key>(live: &World, parent: Entity, old: &World, id: Entity) -> Option<Entity> {
        Some(lookup(live, parent, *old.get::<K>(id)?)?.1)
    }
    let old = &cursor.w;
    let w = &live.w;
    child::<MechanicId>(w, parent, old, id)
        .or_else(|| child::<TargetId>(w, parent, old, id))
        .or_else(|| child::<ExternalInputId>(w, parent, old, id))
        .or_else(|| child::<TargetTermId>(w, parent, old, id))
        .or_else(|| child::<TargetExpressionId>(w, parent, old, id))
        .or_else(|| child::<FactoryId>(w, parent, old, id))
        .or_else(|| child::<UniverseId>(w, parent, old, id))
        .or_else(|| child::<ProjectId>(w, parent, old, id))
}

impl DocumentWorld {
    /// The selected project's current content corresponds to `cursor`. Only
    /// the two original checkpoints establish which entities survived the
    /// edit. A slot freed by this project can already belong to another one.
    pub(in crate::state) fn restore_project(
        &self,
        live: &Self,
        cursor: &Self,
        project: ProjectId,
        authored: u64,
        revision: u64,
    ) -> Result<Self, RuntimeError> {
        let mut next = live.clone();
        let wanted = self.owner(project, None)?;
        let previous = cursor.owner(project, None)?;
        let owner = live.owner(project, None)?;
        let mut members = Vec::new();
        ProjectId::children(&cursor.w, previous, &mut members);
        let mut retained = Vec::with_capacity(members.len() + 1);
        retained.push((wanted, owner));
        for old in members.drain(..) {
            let now = current(live, cursor, old)
                .ok_or(RuntimeError::InvalidOperation("项目内容与撤销记录不一致"))?;
            if let Some(from) = self.w.counterpart(&cursor.w, old) {
                retained.push((from, now));
            } else {
                next.w.despawn(now);
            }
        }
        ProjectId::children(&self.w, wanted, &mut members);
        members.retain(|&id| cursor.w.counterpart(&self.w, id).is_none());
        let map = next
            .w
            .restore_group_from(
                &self.w,
                &members,
                &retained,
                &[(self.root, live.root)],
                &[
                    TypeId::of::<Changed>(),
                    TypeId::of::<Dependencies>(),
                    TypeId::of::<Defaults>(),
                ],
            )
            .ok_or(RuntimeError::InvalidOperation(
                "无法恢复项目实体或其组件引用",
            ))?;
        Self::restamp(&mut next.w, self, cursor, authored, revision, |_, id| {
            map.get(self.w.counterpart(&cursor.w, id)?)
        });
        for from in members {
            Self::revive(&mut next.w, map.resolve(from), revision);
        }
        Ok(next)
    }
}
