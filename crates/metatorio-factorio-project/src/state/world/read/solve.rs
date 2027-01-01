//! Read only the selected production table. Quality ceilings in
//! resolved_inputs still see their actual owners and all sibling scopes.
use super::super::rows::CatalogId;
use super::*;

impl DocumentWorld {
    fn catalog(&self, project: ProjectId) -> Result<Option<&str>, RuntimeError> {
        let owner = self.owner(project, None)?;
        Ok(part::<CatalogId>(&self.w, owner).0.as_deref())
    }
}

impl RuntimeState {
    /// Ordered bindings, including projects that follow the active catalog.
    pub fn project_bindings(&self) -> impl ExactSizeIterator<Item = (ProjectId, Option<&str>)> {
        self.project_rows().map(|p| (p.id(), p.context_id()))
    }

    /// The saved binding only. None follows the host's active catalog.
    pub fn project_context(&self, project: ProjectId) -> Result<Option<&str>, RuntimeError> {
        self.world.catalog(project)
    }
}

impl ReadScope<'_> {
    /// A planning generation doesn't track renames, visual order or ownership
    /// of equal-valued settings. A touched scope still needs a row comparison.
    pub fn unchanged_for_plan(self, revision: u64) -> bool {
        // A mounted edit publishes shared quality changes with the real
        // catalog. A catalog swap has its own guard before this check.
        guard::changed(self.w, self.id) <= revision
    }
}

impl ReadSnapshot {
    /// Recheck detached frames against the current production settings.
    /// Only reports that consume inspections also compare provider values.
    pub(crate) fn plan_scope(
        &self,
        project: ProjectId,
        scope: FactoryId,
        store: &PrototypeStore,
        captured: &crate::ResolvedSettings,
    ) -> Option<ReadScope<'_>> {
        let (id, current) = self
            .0
            .production_inputs(project, Some(scope), Some(store))
            .ok()?;
        builtin_settings()
            .same_plan(&current, captured)
            .then(|| ReadScope::at(&self.0, id))
    }

    pub fn inspections_match(
        &self,
        project: ProjectId,
        scope: FactoryId,
        captured: &crate::LocalSettings,
    ) -> bool {
        self.0
            .scope(project, scope)
            .and_then(|id| self.0.inspectors().resolve(self.world(), id).ok())
            .is_some_and(|layer| captured.same_inspections(&layer))
    }

    pub fn project_context(&self, project: ProjectId) -> Result<Option<&str>, RuntimeError> {
        self.0.catalog(project)
    }
}

impl<'a> ReadScope<'a> {
    /// Extract a single committed row when an API needs the owned domain
    /// type rather than the borrowed component roles in ReadScope::row.
    pub fn factory_entry(self, index: usize) -> Option<metatorio_factorio_model::ProductionEntry> {
        Some(metatorio_factorio_model::ProductionEntry::read(
            self.w,
            *self.rows.get(index)?,
        ))
    }

    pub(in crate::state::world) fn processes<'s>(
        self,
        store: &'s PrototypeStore,
    ) -> impl Iterator<Item = (Entity, &'s metatorio_core::process::FrozenProcess)> {
        let process = self.w.reader::<mechanism::Process>();
        let modes = metatorio_core::Processes::active(store);
        self.rows
            .iter()
            .filter_map(move |&e| Some((e, modes.by_key(process(e)?.value())?)))
    }

    /// A disabled device still mentions its warehouses. The picker reads
    /// every endpoint; the compact numerical frame only needs the ones it
    /// would lose along with disabled configurations.
    pub(super) fn row_sites<'s>(
        self,
        store: &'s PrototypeStore,
        include: impl Fn(Entity) -> bool + 's,
    ) -> impl Iterator<Item = &'s Location> + 's
    where
        'a: 's,
    {
        let world: &'s World = self.w;
        let place = world.reader::<Location>();
        let peer = world.reader::<mechanism::Peer>();
        let process = world.reader::<mechanism::Process>();
        let modes = metatorio_core::Processes::active(store);
        self.rows
            .iter()
            .copied()
            .filter(move |&id| include(id))
            .flat_map(move |id| {
                let ports = process(id)
                    .and_then(|p| modes.by_key(p.value()))
                    .into_iter()
                    .flat_map(|mode| mode.declared_sites());
                place(id)
                    .into_iter()
                    .chain(peer(id).map(mechanism::Peer::value))
                    .chain(ports)
            })
    }

    pub fn source_sites(
        self,
        store: &PrototypeStore,
    ) -> metatorio_factorio_model::frame::SourceSites {
        let locations = self
            .row_sites(store, |_| true)
            .chain(self.balance_keys().filter_map(|r| r.location.as_ref()));
        metatorio_factorio_model::frame::SourceSites::collect(
            self.factory_environment(),
            locations,
            self.budgets().iter().map(|b| &b.metric),
        )
    }

    pub fn factory_environment(self) -> &'a metatorio_factorio_model::FactoryEnvironment {
        part(self.w, self.id)
    }
}

impl ReadSnapshot {
    /// Re-check only after version guards detected a relevant change. Name,
    /// override ownership, resolved settings and physical rows must all match.
    pub fn matches_plan<'a>(
        &self,
        project: ProjectId,
        store: &PrototypeStore,
        selected: &crate::ResolvedSettings,
        captured: ReadScope<'_>,
        scope: FactoryId,
        frame: impl FnOnce() -> &'a metatorio_factorio_model::FactoryFrame,
    ) -> bool {
        let Some(live) = self.plan_scope(project, scope, store, selected) else {
            return false;
        };
        live.name() == captured.name()
            && live
                .local_fields()
                .filter(|k| k.impact().planning())
                .eq(captured.local_fields().filter(|k| k.impact().planning()))
            && live.matches_source(frame())
    }
}
