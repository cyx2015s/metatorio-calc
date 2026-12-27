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
        let w = self.world();
        nodes::<ProjectId>(w, self.world.root)
            .map(move |id| (*part(w, id), part::<CatalogId>(w, id).0.as_deref()))
    }

    /// The saved binding only. None follows the host's active catalog.
    pub fn project_context(&self, project: ProjectId) -> Result<Option<&str>, RuntimeError> {
        self.world.catalog(project)
    }
}

impl ReadSnapshot {
    pub fn project_context(&self, project: ProjectId) -> Result<Option<&str>, RuntimeError> {
        self.0.catalog(project)
    }

    pub(crate) fn calculation_project(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        store: &PrototypeStore,
    ) -> Result<ProjectDocument, RuntimeError> {
        let selected = self.resolved_inputs(project, target, store)?;
        Ok(ProjectDocument {
            id: project,
            name: self
                .project_name(project)
                .ok_or(RuntimeError::ProjectNotFound(project))?
                .to_owned(),
            context_id: self.project_context(project)?.map(str::to_owned),
            settings: selected.settings,
            planning: selected.planning,
            inspection_settings: InspectionSettings::capture(selected.extensions),
            factories: Vec::new(),
            universes: Vec::new(),
        })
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
    /// Extract a single committed row when an API needs the owned domain
    /// type rather than the borrowed component roles in ReadScope::row.
    pub fn factory_entry(self, index: usize) -> Option<MechanicEntry> {
        self.factory_settings()?;
        Some(MechanicEntry::read(self.w, *self.rows.get(index)?))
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
