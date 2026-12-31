//! Resolve owners once, then walk their ordered children. A file ID is
//! unique among siblings of the same type, not across the document.
use super::*;
use crate::settings::{Setting, SettingField};

#[derive(Clone, Copy)]
pub struct ReadProject<'a> {
    document: &'a DocumentWorld,
    id: Entity,
}

impl ReadSnapshot {
    pub fn project(&self, key: ProjectId) -> Option<ReadProject<'_>> {
        self.0.read_project(key)
    }

    pub fn project_rows(&self) -> impl ExactSizeIterator<Item = ReadProject<'_>> {
        self.0.project_rows()
    }

    pub fn resolved_settings(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        self.0.resolve(project, target, None)
    }
}

impl RuntimeState {
    /// A transaction-local borrow. Use read_snapshot to retain a frame across edits.
    pub fn read_project(&self, key: ProjectId) -> Option<ReadProject<'_>> {
        self.world.read_project(key)
    }
    pub fn project_rows(&self) -> impl ExactSizeIterator<Item = ReadProject<'_>> {
        self.world.project_rows()
    }
    pub fn read_scope(&self, key: ProjectId, target: AnalysisScope) -> Option<ReadScope<'_>> {
        self.read_project(key)?.scope(target)
    }
}

impl DocumentWorld {
    fn read_project(&self, key: ProjectId) -> Option<ReadProject<'_>> {
        Some(ReadProject {
            document: self,
            id: self.project(key)?,
        })
    }

    fn project_rows(&self) -> impl ExactSizeIterator<Item = ReadProject<'_>> {
        nodes::<ProjectId>(&self.w, self.root).map(move |id| ReadProject { document: self, id })
    }
}

impl<'a> ReadProject<'a> {
    pub fn entity(self) -> Entity {
        self.id
    }
    pub fn id(self) -> ProjectId {
        *part(&self.document.w, self.id)
    }
    pub fn name(self) -> &'a str {
        &part::<Title>(&self.document.w, self.id).0
    }
    pub fn context_id(self) -> Option<&'a str> {
        part::<rows::CatalogId>(&self.document.w, self.id)
            .0
            .as_deref()
    }
    /// An effective field is borrowed from its owning entity. Change it with
    /// a transaction so that dependent scopes and history advance together.
    ///
    /// ```compile_fail
    /// use metatorio_runtime::{RuntimeState, settings::fields::Milestones};
    /// let mut state = RuntimeState::default();
    /// let project = state.project_rows().next().unwrap();
    /// project.setting::<Milestones>().unwrap().clear();
    /// ```
    pub fn setting<F: SettingField>(self) -> Result<&'a F::Value, RuntimeError> {
        Setting::<F>::resolve(&self.document.w, self.id)
    }
    pub fn inspection_settings(self) -> InspectionSettings {
        InspectionSettings::read(&self.document.w, self.id)
    }
    fn children<K: Key>(self) -> impl ExactSizeIterator<Item = (K, ReadScope<'a>)> + 'a {
        let w = &self.document.w;
        nodes::<K>(w, self.id).map(move |id| (*part(w, id), self.at(id)))
    }
    pub fn factories(self) -> impl ExactSizeIterator<Item = (FactoryId, ReadScope<'a>)> + 'a {
        self.children()
    }
    pub fn universes(self) -> impl ExactSizeIterator<Item = (UniverseId, ReadScope<'a>)> + 'a {
        self.children()
    }
    pub fn scopes(self) -> impl Iterator<Item = (AnalysisScope, ReadScope<'a>)> + 'a {
        scope_nodes(&self.document.w, self.id).map(move |(key, id)| (key, self.at(id)))
    }
    pub fn scope(self, target: AnalysisScope) -> Option<ReadScope<'a>> {
        Some(self.at(scope_id(&self.document.w, self.id, target)?))
    }
    fn at(self, id: Entity) -> ReadScope<'a> {
        ReadScope::at(self.document, id)
    }
}

impl<'a> ReadScope<'a> {
    pub(in crate::state::world) fn at(document: &'a DocumentWorld, id: Entity) -> Self {
        let w = &document.w;
        let project = part::<ChildOf>(w, id).0;
        Self {
            w,
            id,
            rows: order::<MechanicId>(w, id),
            versions: document.dependencies(project, id),
        }
    }
    pub fn entity(self) -> Entity {
        self.id
    }
    pub fn setting<F: SettingField>(self) -> Result<&'a F::Value, RuntimeError> {
        Setting::<F>::resolve(self.w, self.id)
    }
    pub fn local_fields(self) -> impl Iterator<Item = crate::SettingKey> + 'a {
        builtin_settings().owned_keys(self.w, self.id)
    }
    pub fn inspection_settings(self) -> InspectionSettings {
        InspectionSettings::read(self.w, self.id)
    }
    pub fn row_entity(self, index: usize) -> Option<Entity> {
        self.rows.get(index).copied()
    }
    pub(crate) fn target_index(self, id: TargetId) -> Option<usize> {
        Some(lookup(self.w, self.id, id)?.0)
    }
    pub(crate) fn external_input_index(self, id: ExternalInputId) -> Option<usize> {
        Some(lookup(self.w, self.id, id)?.0)
    }
    pub fn target_id(self, index: usize) -> Option<TargetId> {
        Some(*part(
            self.w,
            *order::<TargetId>(self.w, self.id).get(index)?,
        ))
    }
    pub fn external_input_id(self, index: usize) -> Option<ExternalInputId> {
        Some(*part(
            self.w,
            *order::<ExternalInputId>(self.w, self.id).get(index)?,
        ))
    }
    /// Panics for indices outside `0..self.external_input_count()`.
    pub fn external_input(self, index: usize) -> (Option<&'a Location>, &'a DualVar, f64) {
        let e = order::<ExternalInputId>(self.w, self.id)[index];
        if let Some(input) = self.w.get::<ExternalInput>(e) {
            (None, &input.flow, input.penalty)
        } else {
            let input = part::<crate::document::LocatedExternalInput>(self.w, e);
            (Some(&input.flow.location), &input.flow.flow, input.penalty)
        }
    }
    pub fn expression_id(self, index: usize) -> Option<TargetExpressionId> {
        Some(*part(
            self.w,
            *order::<TargetExpressionId>(self.w, self.id).get(index)?,
        ))
    }
    /// Original terms in file order, before coefficients are combined.
    /// Panics for indices outside `0..self.expression_count()`.
    pub fn terms(
        self,
        expression: usize,
    ) -> impl ExactSizeIterator<Item = (Option<&'a Location>, &'a DualVar, f64)> + 'a {
        let parent = order::<TargetExpressionId>(self.w, self.id)[expression];
        let terms = self.w.reader::<TargetTerm>();
        let located = self
            .w
            .reader::<TargetTerm<metatorio_core::LocatedDualVar>>();
        nodes::<TargetTermId>(self.w, parent).map(move |id| {
            if let Some(t) = terms(id) {
                (None, &t.flow, t.coefficient)
            } else {
                let t = located(id).expect("committed expression term");
                (Some(&t.flow.location), &t.flow.flow, t.coefficient)
            }
        })
    }

    pub fn term_id(self, expression: usize, term: usize) -> Option<TargetTermId> {
        let e = *order::<TargetExpressionId>(self.w, self.id).get(expression)?;
        Some(*part(self.w, *order::<TargetTermId>(self.w, e).get(term)?))
    }
}
