//! Bounded mutations on the unpublished World. Tables own their children.
//! Only importing a new tree visits all rows in its subtree.
use super::*;
use crate::document::LocatedExternalInput;
use crate::settings::{Setting, SettingField};
use rows::{CatalogId, Constraints};

pub(in crate::state) trait FlowRow: Node + Clone + Send + Sync + 'static {
    fn same_inputs(a: &[Self], b: &[Self]) -> bool;
}
impl<F: metatorio_solver::ItemIdent + Send + Sync + 'static> FlowRow for FlowTarget<F> {
    fn same_inputs(a: &[Self], b: &[Self]) -> bool {
        same_targets(a, b)
    }
}
impl<F: metatorio_solver::ItemIdent + Send + Sync + 'static> FlowRow for TargetExpression<F> {
    fn same_inputs(a: &[Self], b: &[Self]) -> bool {
        same_expressions(a, b)
    }
}
fn same_sources<T: Node<Id = ExternalInputId>>(a: &[T], b: &[T]) -> bool {
    a == b || (a.len() == b.len() && ordered(a, Node::key) == ordered(b, Node::key))
}
impl FlowRow for ExternalInput {
    fn same_inputs(a: &[Self], b: &[Self]) -> bool {
        same_sources(a, b)
    }
}
impl FlowRow for LocatedExternalInput {
    fn same_inputs(a: &[Self], b: &[Self]) -> bool {
        same_sources(a, b)
    }
}

impl DocumentWorld {
    pub(in crate::state) fn finish_edit(&mut self) -> bool {
        self.frames.take();
        let version = if InspectionSettings::present(&self.w) {
            crate::document::INSPECTION_SETTINGS_SCHEMA_VERSION
        } else if builtin_settings().has_overrides(&self.w) {
            crate::document::SCOPED_SETTINGS_SCHEMA_VERSION
        } else {
            crate::document::DOCUMENT_SCHEMA_VERSION
        };
        if part::<Schema>(&self.w, self.root).version == version {
            return false;
        }
        self.w.insert(self.root, Schema { version });
        true
    }

    pub(in crate::state) fn stable_ids(&self) -> impl Iterator<Item = u64> + '_ {
        let w = &self.w;
        w.iter::<ProjectId>()
            .map(|(_, v)| v.0)
            .chain(w.iter::<FactoryId>().map(|(_, v)| v.0))
            .chain(w.iter::<UniverseId>().map(|(_, v)| v.0))
            .chain(w.iter::<TargetId>().map(|(_, v)| v.0))
            .chain(w.iter::<TargetExpressionId>().map(|(_, v)| v.0))
            .chain(w.iter::<TargetTermId>().map(|(_, v)| v.0))
            .chain(w.iter::<MechanicId>().map(|(_, v)| v.0))
            .chain(w.iter::<ExternalInputId>().map(|(_, v)| v.0))
    }
}

impl Edit<'_> {
    pub(in crate::state) fn ecs(&self) -> &World {
        &self.world.w
    }
    pub(in crate::state) fn ecs_mut(&mut self) -> &mut World {
        &mut self.world.w
    }

    pub(in crate::state) fn setting<F: SettingField>(
        &self,
        p: ProjectId,
        s: Option<AnalysisScope>,
    ) -> Result<&F::Value, RuntimeError> {
        Setting::<F>::resolve(self.ecs(), self.world.owner(p, s)?)
    }

    /// Mark a node and its owners. Changing one row never stamps its peers.
    pub(in crate::state) fn touch(&mut self, id: Entity) {
        let mut at = Some(id);
        while let Some(e) = at {
            if e == self.world.root {
                break;
            }
            self.world.w.insert(e, Changed(self.rev));
            at = self.world.w.get::<ChildOf>(e).map(|v| v.0);
        }
    }

    pub(in crate::state) fn add_project(&mut self, project: ProjectDocument) {
        let DocumentWorld {
            root, w, issued, ..
        } = &mut self.world;
        Arc::make_mut(issued).insert(project.id);
        append(w, *root, &project, self.rev, None);
        w.insert(*root, Changed(self.rev));
    }

    pub(in crate::state) fn remove_project(&mut self, p: ProjectId) -> Result<(), RuntimeError> {
        let DocumentWorld { root, w, .. } = &mut self.world;
        let (i, _) = lookup(w, *root, p).ok_or(RuntimeError::ProjectNotFound(p))?;
        erase::<ProjectDocument>(w, *root, i);
        w.insert(*root, Changed(self.rev));
        self.closed = Some(p);
        Ok(())
    }

    pub(in crate::state) fn reorder_project(
        &mut self,
        p: ProjectId,
        pos: usize,
    ) -> Result<bool, RuntimeError> {
        let DocumentWorld { root, w, .. } = &mut self.world;
        let (i, _) = lookup(w, *root, p).ok_or(RuntimeError::ProjectNotFound(p))?;
        let changed = move_child::<ProjectId>(w, *root, i, pos);
        if changed {
            w.insert(*root, Changed(self.rev));
        }
        Ok(changed)
    }

    pub(in crate::state) fn add_scope<T: Node>(
        &mut self,
        p: ProjectId,
        scope: &T,
    ) -> Result<(), RuntimeError> {
        let owner = self.world.owner(p, None)?;
        append(&mut self.world.w, owner, scope, self.rev, None);
        self.touch(owner);
        Ok(())
    }

    pub(in crate::state) fn remove_scope(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
    ) -> Result<(), RuntimeError> {
        self.world.owner(p, Some(s))?;
        let owner = self.world.owner(p, None)?;
        let (i, _) = scope_index(&self.world.w, owner, s).unwrap();
        match s {
            AnalysisScope::Factory(_) => erase::<FactoryDocument>(&mut self.world.w, owner, i),
            AnalysisScope::Universe(_) => erase::<UniverseDocument>(&mut self.world.w, owner, i),
        }
        self.touch(owner);
        Ok(())
    }

    pub(in crate::state) fn reorder_scope(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
        pos: usize,
    ) -> Result<bool, RuntimeError> {
        self.world.owner(p, Some(s))?;
        let owner = self.world.owner(p, None)?;
        let (i, _) = scope_index(&self.world.w, owner, s).unwrap();
        let changed = match s {
            AnalysisScope::Factory(_) => move_child::<FactoryId>(&mut self.world.w, owner, i, pos),
            AnalysisScope::Universe(_) => {
                move_child::<UniverseId>(&mut self.world.w, owner, i, pos)
            }
        };
        if changed {
            self.touch(owner);
        }
        Ok(changed)
    }

    pub(in crate::state) fn rename(
        &mut self,
        p: ProjectId,
        s: Option<AnalysisScope>,
        name: String,
    ) -> Result<bool, RuntimeError> {
        let id = self.world.owner(p, s)?;
        if part::<Title>(self.ecs(), id).0 == name {
            return Ok(false);
        }
        self.world.w.insert(id, Title(name));
        self.touch(id);
        Ok(true)
    }

    pub(in crate::state) fn set_context(
        &mut self,
        p: ProjectId,
        context: Option<String>,
    ) -> Result<bool, RuntimeError> {
        let id = self.world.owner(p, None)?;
        if part::<CatalogId>(self.ecs(), id).0 == context {
            return Ok(false);
        }
        self.world.w.insert(id, CatalogId(context));
        invalidate(&mut self.world.w, id, self.rev);
        Ok(true)
    }

    pub(in crate::state) fn table<T: FlowRow>(
        &self,
        p: ProjectId,
        target: AnalysisScope,
    ) -> Result<Vec<T>, RuntimeError> {
        let id = self.world.owner(p, Some(target))?;
        Ok(materialize(self.ecs(), id))
    }

    pub(in crate::state) fn write_table<T: FlowRow>(
        &mut self,
        p: ProjectId,
        target: AnalysisScope,
        values: Vec<T>,
    ) -> Result<(), RuntimeError> {
        let scope = self.world.owner(p, Some(target))?;
        let before = materialize::<T>(self.ecs(), scope);
        if before == values {
            return Ok(());
        }
        let w = &mut self.world.w;
        replace_rows(w, scope, &before, &values, self.rev);
        if !T::same_inputs(&before, &values) {
            invalidation(w, scope).solve = self.rev;
            quality::rebuild(w, scope, false, true);
        }
        self.touch(scope);
        Ok(())
    }

    pub(in crate::state) fn change_context(
        &mut self,
        p: ProjectId,
        id: FactoryId,
        action: FactoryContextAction,
    ) -> Result<bool, RuntimeError> {
        let e = self.world.owner(p, Some(AnalysisScope::Factory(id)))?;
        let changed =
            apply_factory_context(self.world.w.get_mut(e).expect("factory settings"), action)?;
        if changed {
            invalidate(&mut self.world.w, e, self.rev);
            self.touch(e);
        }
        Ok(changed)
    }

    pub(in crate::state) fn constraints(
        &self,
        p: ProjectId,
        target: AnalysisScope,
    ) -> Result<&Constraints, RuntimeError> {
        Ok(part(self.ecs(), self.world.owner(p, Some(target))?))
    }

    pub(in crate::state) fn change_constraints(
        &mut self,
        p: ProjectId,
        target: AnalysisScope,
        edit: impl FnOnce(&mut Constraints) -> bool,
    ) -> Result<bool, RuntimeError> {
        let e = self.world.owner(p, Some(target))?;
        if !edit(self.world.w.get_mut(e).expect("factory constraints")) {
            return Ok(false);
        }
        self.row = None;
        invalidate(&mut self.world.w, e, self.rev);
        self.touch(e);
        Ok(true)
    }
}

impl Edit<'_> {
    // Observe ownership as well as effective values. Wait for implicit
    // quality fixes before deciding whether this edit has any effect.
    pub(in crate::state) fn flush_settings(&mut self, p: ProjectId) -> Result<(), RuntimeError> {
        let old = self.state.world();
        let project = self.world.owner(p, None)?;
        let fields = builtin_settings();
        let w = &mut self.world.w;
        let (_, defaults) = fields.component_changes(old, w, project)?;
        let mut any = !defaults.is_empty();
        for change in defaults {
            set_default_revision(w, project, change.key, self.rev);
        }
        let scopes = nodes::<FactoryId>(w, project)
            .chain(nodes::<UniverseId>(w, project))
            .collect::<Vec<_>>();
        let mut inherited = Vec::new();
        for id in scopes {
            if !old.contains(id) {
                continue;
            }
            let (stored, changes) = fields.component_changes(old, w, id)?;
            if changes.is_empty() {
                continue;
            }
            any = true;
            // Inheritance affects guards and computations, not the persisted
            // value or the scope receiving focus when this edit is undone.
            if stored {
                w.insert(id, Changed(self.rev));
            } else {
                inherited.push(id);
            }
            let deps = invalidation(w, id);
            deps.inputs = self.rev;
            for change in changes {
                if change.value_changed && change.impact.solve() {
                    deps.solve = self.rev;
                }
                if change.value_changed && change.impact.planning() {
                    deps.planning = self.rev;
                }
            }
        }
        if any {
            w.insert(project, Changed(self.rev));
            self.row = None;
        }
        if !inherited.is_empty() {
            // Capture focus before publishing inherited versions to readers.
            self.focus = Some(self.world.focus(&self.state.world, self.rev));
            for id in inherited {
                self.world.w.insert(id, Changed(self.rev));
            }
        }
        Ok(())
    }
}
