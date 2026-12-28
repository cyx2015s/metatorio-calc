//! Publish a detached planning project in one transaction. Temporary
//! identities, history and clocks are local to the preparation worker.
use super::*;

/// Only the live columns survive preparation. The worker has no inspector
/// registry or other workspace state that should displace the receiver's.
pub(crate) struct ProjectDraft {
    world: DocumentWorld,
    project: Entity,
    factory: Entity,
}

impl ProjectDraft {
    pub(crate) fn capture(
        state: RuntimeState,
        key: ProjectId,
        factory: FactoryId,
    ) -> Result<Self, RuntimeError> {
        let world = state.world;
        let project = world.owner(key, None)?;
        let w = &world.w;
        let &[id] = order::<FactoryId>(w, project) else {
            return Err(invalid_scope());
        };
        if *part::<FactoryId>(w, id) != factory
            || !order::<UniverseId>(w, project).is_empty()
            || order::<ProjectId>(w, world.root) != [project]
            || world.inspectors().keys().next().is_some()
        {
            return Err(invalid_scope());
        }
        let price = w.reader::<ExternalInput>();
        crate::supply::explicit_prices(
            nodes::<ExternalInputId>(w, id).map(|e| price(e).expect("draft price")),
        )?;
        Ok(Self {
            world,
            project,
            factory: id,
        })
    }

    pub(crate) fn context_id(&self) -> Option<&str> {
        part::<CatalogId>(&self.world.w, self.project).0.as_deref()
    }

    pub(crate) fn attach(
        &mut self,
        apply: impl FnOnce(read::ReadScope<'_>, &mut ComponentEdit<'_>) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let snapshot = self.world.clone();
        let scope = read::ReadScope::at(&snapshot, self.factory);
        ComponentEdit::stage(&mut self.world.w, self.world.root, |edit| {
            apply(scope, edit)
        })
    }

    pub(crate) fn publish(self, state: &mut RuntimeState) -> Result<DispatchResult, RuntimeError> {
        let mut group = vec![self.project];
        ProjectId::children(&self.world.w, self.project, &mut group);
        let mut edit = state.transaction();
        let rev = edit.rev;
        let project_key: ProjectId = edit.ids.allocate();
        let factory_key: FactoryId = edit.ids.allocate();
        let inspectors = edit.world.inspectors().clone();
        let DocumentWorld {
            w, root, issued, ..
        } = &mut edit.world;
        let copies = w
            .copy_group_from(&self.world.w, &group, &[(self.world.root, *root)])
            .ok_or(RuntimeError::InvalidOperation(
                "草稿实体已失效或组件引用方式不一致",
            ))?;
        let project = copies.resolve(self.project);
        let factory = copies.resolve(self.factory);

        // The root binding also covers plugin links to the workspace.
        w.insert(project, project_key);
        w.insert(factory, factory_key);
        Arc::make_mut(issued).insert(project_key);
        link::<ProjectId>(w, *root, project, None);
        set_order::<FactoryId>(w, project, vec![factory]);
        w.remove::<Defaults>(project);
        w.insert(*root, Changed(rev));
        invalidate(w, project, rev);
        invalidate(w, factory, rev);
        inspectors.write(w, project, None, &Default::default());
        inspectors.write(w, factory, Some(project), &Default::default());
        Contents::<MechanicEntry, ExternalInput, DualVar>::rekey(w, factory, &mut edit.ids, rev);

        let mut out = Outcome::meta(project_key);
        let ids = &mut out.created;
        ids.project(project_key);
        ids.factory(factory_key);
        ids.mechanics = assigned(w, factory).collect();
        ids.targets = assigned(w, factory).collect();
        ids.external_inputs = assigned(w, factory).collect();
        ids.target_expressions = assigned(w, factory).collect();
        ids.target_terms = nodes::<TargetExpressionId>(w, factory)
            .flat_map(|e| assigned(w, e))
            .collect();
        edit.commit(out, "新建规划项目")
    }
}

fn assigned<K: Key>(w: &World, parent: Entity) -> impl Iterator<Item = K> + '_ {
    let read = w.reader::<K>();
    nodes::<K>(w, parent).map(move |e| *read(e).expect("assigned key"))
}

fn invalid_scope() -> RuntimeError {
    RuntimeError::InvalidOperation("草稿需要保留最初创建的单个工厂")
}
