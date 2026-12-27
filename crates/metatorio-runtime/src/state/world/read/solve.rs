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
    /// of equal-valued settings. A touched scope still needs same_plan_source.
    pub(crate) fn unchanged_for_plan(
        self,
        revision: u64,
        order: &[String],
        captured_limit: Option<&str>,
    ) -> bool {
        use crate::settings::{Setting, fields::QualityLimit};
        if guard::changed(self.w, self.id) > revision {
            return false;
        }
        let project = part::<ChildOf>(self.w, self.id).0;
        if guard::changed(self.w, project) <= revision
            || matches!(
                self.w.get::<Setting<QualityLimit>>(self.id),
                Some(Setting::Own(_))
            )
        {
            return true;
        }
        // Storeless edits (RuntimeState::dispatch) can't publish catalog-
        // dependent quality changes. A sibling may alter an inherited ceiling
        // even if no setting changed. Use per-scope counts, not row scans.
        let above = quality::increases(self.w, project, order).shared;
        if above > 0 {
            Some(order[above].as_str()) == captured_limit
        } else {
            self.setting::<QualityLimit>()
                .is_ok_and(|q| q.as_deref() == captured_limit)
        }
    }
}

impl ReadSnapshot {
    pub(crate) fn inspections_match(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
        captured: &InspectionSettings,
    ) -> bool {
        self.0
            .scope(project, scope)
            .and_then(|id| self.0.inspectors().resolve(self.world(), id).ok())
            .is_some_and(|layer| captured.same_values(&layer))
    }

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
