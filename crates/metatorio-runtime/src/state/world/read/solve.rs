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
    pub(crate) fn unchanged_for_plan(self, revision: u64) -> bool {
        // A mounted edit publishes shared quality changes with the real
        // catalog. A catalog swap has its own guard before this check.
        guard::changed(self.w, self.id) <= revision
    }
}

impl ReadSnapshot {
    /// Recheck editable snapshots against the current production settings.
    /// Only reports that consume inspections also compare provider values.
    pub(crate) fn plan_scope(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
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

    pub(crate) fn inspections_match(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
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

    pub(crate) fn factory_document(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<FactoryDocument, RuntimeError> {
        let id = self
            .0
            .owner(project, Some(AnalysisScope::Factory(factory)))?;
        Ok(FactoryDocument::read(&self.0.w, id))
    }

    pub(crate) fn universe_document(
        &self,
        project: ProjectId,
        universe: UniverseId,
    ) -> Result<UniverseDocument, RuntimeError> {
        let id = self
            .0
            .owner(project, Some(AnalysisScope::Universe(universe)))?;
        Ok(UniverseDocument::read(&self.0.w, id))
    }
}

impl<'a> ReadScope<'a> {
    /// Project only the new right-hand side of a proven numeric layout.
    /// The weak pointer is the identity of the complete frozen array,
    /// independent of file IDs and of unrelated changes to other scopes.
    pub(crate) fn target_values(self, base: &FactoryDocument) -> Option<Vec<f64>> {
        use super::super::rows::Constant;
        use crate::document::FrozenRows;
        if !self
            .w
            .get::<FrozenRows<MechanicEntry>>(self.id)?
            .shares(&base.mechanics)
        {
            return None;
        }
        let price = self.w.reader::<ExternalInput>();
        let target = self.w.reader::<FlowTarget>();
        let term = self.w.reader::<TargetTerm>();
        base.target_values(
            self.factory_settings()?,
            (self.strict_source(), self.strict_sink()),
            self.budgets(),
            nodes::<ExternalInputId>(self.w, self.id).map(|e| price(e).expect("committed price")),
            nodes::<TargetId>(self.w, self.id).map(|e| target(e).expect("committed target")),
            nodes::<TargetExpressionId>(self.w, self.id).map(|e| {
                let terms =
                    nodes::<TargetTermId>(self.w, e).map(|t| term(t).expect("committed term"));
                (part::<Constant>(self.w, e).0, terms)
            }),
        )
    }

    /// Extract a single committed row when an API needs the owned domain
    /// type rather than the borrowed component roles in ReadScope::row.
    pub fn factory_entry(self, index: usize) -> Option<MechanicEntry> {
        self.factory_settings()?;
        Some(MechanicEntry::read(self.w, *self.rows.get(index)?))
    }

    /// Read only the location and flow columns. Disabled rows still
    /// establish locations, as for a full solve. Keep budget-only sites
    /// separate until the worker has computed this scope's reachability.
    pub fn universe_sites(self) -> Option<crate::universe::SourceSites> {
        use crate::document::LocatedExternalInput;
        use metatorio_core::LocatedDualVar;
        self.w.get::<UniverseId>(self.id)?;
        let place = self.w.reader::<Location>();
        let input = self.w.reader::<LocatedExternalInput>();
        let target = self.w.reader::<FlowTarget<LocatedDualVar>>();
        let term = self.w.reader::<TargetTerm<LocatedDualVar>>();
        let locations = self
            .rows
            .iter()
            .map(|&e| place(e).expect("committed location"))
            .chain(
                nodes::<ExternalInputId>(self.w, self.id)
                    .map(|e| &input(e).expect("committed input").flow.location),
            )
            .chain(
                nodes::<TargetId>(self.w, self.id)
                    .map(|e| &target(e).expect("committed target").flow.location),
            )
            .chain(
                nodes::<TargetExpressionId>(self.w, self.id)
                    .flat_map(|e| nodes::<TargetTermId>(self.w, e))
                    .map(|e| &term(e).expect("committed term").flow.location),
            );
        Some(crate::universe::SourceSites::collect(
            locations,
            self.budgets().iter().map(|b| &b.metric),
        ))
    }

    pub fn universe_entry(self, index: usize) -> Option<crate::UniverseMechanicEntry> {
        self.w.get::<UniverseId>(self.id)?;
        Some(crate::UniverseMechanicEntry::read(
            self.w,
            *self.rows.get(index)?,
        ))
    }

    pub fn factory_settings(self) -> Option<&'a crate::document::FactorySettings> {
        self.w.get(self.id)
    }
}
