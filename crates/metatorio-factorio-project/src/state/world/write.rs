//! Bounded mutations on the unpublished World. Tables own their children.
//! Detached settings write one column. Publication compares shared project
//! defaults once, then checks ownership and effective changes in each scope.
use super::*;
use crate::settings::{Setting, SettingField, live_changes};
use rows::{CatalogId, Constraints};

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
        s: Option<FactoryId>,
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
        erase::<ProjectId>(w, *root, i);
        w.insert(*root, Changed(self.rev));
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

    pub(in crate::state) fn remove_scope(
        &mut self,
        p: ProjectId,
        s: FactoryId,
    ) -> Result<(), RuntimeError> {
        self.world.owner(p, Some(s))?;
        let owner = self.world.owner(p, None)?;
        let (i, _) = lookup(&self.world.w, owner, s).unwrap();
        erase::<FactoryId>(&mut self.world.w, owner, i);
        self.touch(owner);
        Ok(())
    }

    pub(in crate::state) fn reorder_scope(
        &mut self,
        p: ProjectId,
        s: FactoryId,
        pos: usize,
    ) -> Result<bool, RuntimeError> {
        self.world.owner(p, Some(s))?;
        let owner = self.world.owner(p, None)?;
        let (i, _) = lookup(&self.world.w, owner, s).unwrap();
        let changed = move_child::<FactoryId>(&mut self.world.w, owner, i, pos);
        if changed {
            self.touch(owner);
        }
        Ok(changed)
    }

    pub(in crate::state) fn rename(
        &mut self,
        p: ProjectId,
        s: Option<FactoryId>,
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

    /// Staged by the runtime against the same base catalog that will be
    /// used after commit. Clearing the final source also removes the component.
    pub(in crate::state) fn configure_processes(
        &mut self,
        id: Entity,
        provider: &str,
        plan: Option<metatorio_factorio_catalog::processes::ProcessPlan>,
        store: &PrototypeStore,
    ) -> Result<bool, RuntimeError> {
        let previous = self
            .ecs()
            .get::<rows::ProjectPlans>(id)
            .cloned()
            .unwrap_or_default();
        let next = previous
            .with(provider.to_owned(), plan)
            .map_err(RuntimeError::InvalidValue)?;
        if previous.same_instance(&next) {
            return Ok(false);
        }
        let installed = store.resource::<rows::ProjectPlans>();
        if !next.is_empty() && installed != Some(&next) {
            return Err(RuntimeError::InvalidOperation(
                "请先使用项目绑定的原型编译生产扩展",
            ));
        }
        // The panel does not own other factories. Never publish a new
        // inventory which orphans their rows, dormant orders or budgets.
        if previous.get(provider).is_some() {
            let modes = metatorio_core::Processes::active(store);
            let w = self.ecs();
            for (_, owner) in scope_nodes(w, id) {
                let scope = read::ReadScope::at(&self.world, owner);
                let default = scope.factory_environment().default_location();
                let check = |location: &Location| {
                    if let Some(key) = location.custom_id()
                        && key.namespace() == provider
                        && !modes.knows_site(key)
                    {
                        return Err(RuntimeError::InvalidValue(format!(
                            "工厂「{}」仍在使用地点 {location}，请保留该站点或先移除相关引用",
                            scope.name()
                        )));
                    }
                    Ok(())
                };
                for (position, row) in scope.rows().enumerate() {
                    let fields = row.content;
                    for site in row.location.into_iter().chain(fields.peer) {
                        check(site)?;
                    }
                    if fields.process.is_some_and(|k| k.provider == provider) {
                        metatorio_core::expand::validate_instance(
                            store,
                            fields,
                            row.location.or(default.as_ref()),
                        )
                        .map_err(|reason| {
                            RuntimeError::InvalidValue(format!(
                                "工厂「{}」的第 {} 行仍在使用该生产方式，请先调整该行。{reason}",
                                scope.name(),
                                position + 1
                            ))
                        })?;
                    }
                }
                for entry in nodes::<ExternalInputId>(w, owner)
                    .chain(nodes::<TargetId>(w, owner))
                    .chain(
                        nodes::<TargetExpressionId>(w, owner)
                            .flat_map(|e| nodes::<TargetTermId>(w, e)),
                    )
                {
                    if let Some(site) = &part::<metatorio_core::Resource>(w, entry).location {
                        check(site)?;
                    }
                }
                for site in scope.budgets().iter().flat_map(|b| b.metric.locations()) {
                    check(site)?;
                }
            }
        }
        if let Some(compiled) = installed.filter(|_| !next.is_empty()) {
            self.world.w.insert(id, compiled.clone());
        } else {
            self.world.w.remove::<rows::ProjectPlans>(id);
        }
        invalidate(&mut self.world.w, id, self.rev);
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

    pub(in crate::state) fn change_context(
        &mut self,
        p: ProjectId,
        scope: FactoryId,
        action: FactoryContextAction,
        store: Option<&PrototypeStore>,
    ) -> Result<bool, RuntimeError> {
        let e = self.world.owner(p, Some(scope))?;
        let settings = self
            .world
            .w
            .get_mut::<metatorio_factorio_model::FactoryEnvironment>(e)
            .expect("factory environment");
        let previous = settings.default_location();
        let changed = match action {
            FactoryContextAction::SetPlanet { planet } => replace(&mut settings.planet, planet),
            FactoryContextAction::SetSurface { surface } => replace(&mut settings.surface, surface),
        };
        if changed {
            let default = settings.default_location();
            if default != previous {
                if default.is_some() {
                    flows::check_default(self.ecs(), e, default.as_ref())?;
                }
                let w = self.ecs();
                if let Some(store) = store
                    && w.iter::<mechanism::Process>().next().is_some()
                {
                    let site = w.reader::<Location>();
                    let content = read::content_reader(w);
                    for (row, mode) in read::ReadScope::at(&self.world, e).processes(store) {
                        if site(row).is_none() {
                            let fields = content(row);
                            mode.check_instance(
                                store,
                                default.as_ref(),
                                fields.machine,
                                fields.item,
                                fields.peer,
                            )
                            .map_err(RuntimeError::InvalidValue)?;
                        }
                    }
                }
            }
            invalidate(&mut self.world.w, e, self.rev);
            self.touch(e);
        }
        Ok(changed)
    }

    pub(in crate::state) fn constraints(
        &self,
        p: ProjectId,
        target: FactoryId,
    ) -> Result<&Constraints, RuntimeError> {
        Ok(part(self.ecs(), self.world.owner(p, Some(target))?))
    }

    pub(in crate::state) fn change_constraints(
        &mut self,
        p: ProjectId,
        target: FactoryId,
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
        let w = &mut self.world.w;
        let (_, defaults) = live_changes(old, w, project, None)?;
        let mut any = !defaults.is_empty();
        for change in &defaults {
            set_default_revision(w, project, change.key, self.rev);
        }
        let scopes = nodes::<FactoryId>(w, project).collect::<Vec<_>>();
        let mut inherited = Vec::new();
        for id in scopes {
            if !old.contains(id) {
                continue;
            }
            let (stored, changes) = live_changes(old, w, id, Some((project, &defaults)))?;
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
            self.focus = self.world.focus(&self.state.world, self.rev);
            for id in inherited {
                self.world.w.insert(id, Changed(self.rev));
            }
        }
        Ok(())
    }
}
