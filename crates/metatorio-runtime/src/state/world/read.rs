//! Pinned, ordered access to a committed World. Row borrows and their
//! edit/solve stamps always refer to the same generation. File IDs are
//! stable across publications, entity handles are private to this view.
use super::*;
mod editor;
pub(super) mod frame;
mod project;
mod solve;
pub use super::production::LocalEditPreview;
use metatorio_core::{DualVar, IdWithQuality, Transport, mechanic::MechanicComponents};
pub use project::ReadProject;

#[derive(Clone)]
pub struct ReadSnapshot(DocumentWorld, u64);

impl RuntimeState {
    pub fn read_snapshot(&self) -> ReadSnapshot {
        ReadSnapshot(self.world.clone(), self.session.revision)
    }
}

impl ReadSnapshot {
    pub fn revision(&self) -> u64 {
        self.1
    }
    pub fn is_current(&self, state: &RuntimeState) -> bool {
        self.0.instance == state.document_instance()
            && self.1 == state.session.revision
            && self.0.w.same_snapshot(state.world())
    }

    /// Borrow extension components or join native columns in this frame.
    pub fn world(&self) -> &World {
        &self.0.w
    }

    pub fn resolved_inputs(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        store: &PrototypeStore,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        self.0.resolve(project, target, Some(store))
    }

    /// Read only the ceiling inputs. Keep large research, preferences and
    /// inspection data out of this display query.
    pub(crate) fn quality_inputs<'a>(
        &'a self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
        store: &'a PrototypeStore,
    ) -> Result<(bool, Option<&'a str>), RuntimeError> {
        use crate::settings::{Setting, fields};
        let owner = self.0.owner(project, scope)?;
        if *Setting::<fields::AllAccessible>::resolve(self.world(), owner)? {
            return Ok((true, None));
        }
        let saved = Setting::<fields::QualityLimit>::resolve(self.world(), owner)?;
        let raised = self.0.raised_limit(project, scope, owner, store)?;
        Ok((false, raised.or(saved.as_deref())))
    }
    pub fn editor_document(&self) -> crate::editor::EditorDocument {
        self.0.editor_document()
    }

    /// Build the file boundary value without borrowing the live runtime.
    pub fn export_document(&self) -> AppDocument {
        self.0.export()
    }

    pub fn export_project(&self, project: ProjectId) -> Result<ProjectDocument, RuntimeError> {
        self.0.export_project(project)
    }

    pub fn projects(&self) -> impl ExactSizeIterator<Item = (ProjectId, &str)> {
        self.project_rows().map(|p| (p.id(), p.name()))
    }
    pub fn inspection_controls(&self) -> &[crate::settings::InspectionControl] {
        self.0.inspectors().controls()
    }

    pub fn project_name(&self, project: ProjectId) -> Option<&str> {
        Some(&part::<Title>(&self.0.w, self.0.project(project)?).0)
    }

    pub fn scopes(&self, project: ProjectId) -> impl Iterator<Item = (AnalysisScope, &str)> {
        let w = &self.0.w;
        self.0
            .project(project)
            .into_iter()
            .flat_map(move |p| scope_nodes(w, p))
            .map(move |(scope, id)| (scope, part::<Title>(w, id).0.as_str()))
    }

    pub fn scope(&self, project: ProjectId, target: AnalysisScope) -> Option<ReadScope<'_>> {
        self.project(project)?.scope(target)
    }

    /// Capture a settings form once when it is opened. Keep a saved null
    /// distinct from the effective quality ceiling of an older project.
    pub fn settings(
        &self,
        project: ProjectId,
        target: AnalysisScope,
        defaults: bool,
        store: Option<&PrototypeStore>,
    ) -> Result<ReadSettings, RuntimeError> {
        use crate::settings::{Setting, fields::QualityLimit};
        let w = &self.0.w;
        let owner = self.0.owner(project, None)?;
        let scope = self.0.owner(project, Some(target))?;
        let selected = if defaults { owner } else { scope };
        let effective = self
            .0
            .resolve(project, (!defaults).then_some(target), store)?;
        Ok(ReadSettings {
            effective,
            saved_quality_limit: Setting::<QualityLimit>::resolve(w, selected)?.clone(),
            local_fields: builtin_settings().owned_keys(w, scope).collect(),
            project_inspections: InspectionSettings::read(w, owner),
            local_inspections: InspectionSettings::read(w, scope),
        })
    }
}

pub struct ReadSettings {
    pub effective: crate::ResolvedSettings,
    pub saved_quality_limit: Option<String>,
    pub local_fields: Vec<crate::SettingKey>,
    pub project_inspections: InspectionSettings,
    pub local_inspections: InspectionSettings,
}

#[derive(Clone, Copy)]
pub struct ReadScope<'a> {
    pub(super) w: &'a World,
    pub(super) id: Entity,
    rows: &'a [Entity],
    versions: Dependencies,
}

#[derive(Clone, Copy)]
pub struct ReadRow<'a> {
    pub id: MechanicId,
    pub enabled: bool,
    pub location: Option<&'a Location>,
    pub content: ReadContent<'a>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ReadContent<'a> {
    Local(MechanicComponents<'a>),
    /// The row's location is the ground endpoint. Borrow the direction, item and platform.
    Cargo(Transport, &'a IdWithQuality, &'a Location),
}

impl<'a> ReadRow<'a> {
    /// Borrow the activity's roles for both ordinary and located production.
    /// Orbital transport rows carry cargo instead.
    pub fn local(self) -> Option<MechanicComponents<'a>> {
        self.content.local()
    }
}

impl<'a> ReadContent<'a> {
    pub fn local(self) -> Option<MechanicComponents<'a>> {
        match self {
            Self::Local(components) => Some(components),
            Self::Cargo(..) => None,
        }
    }
}

impl<'a> ReadScope<'a> {
    pub fn name(self) -> &'a str {
        &part::<Title>(self.w, self.id).0
    }
    /// Scope-wide dependencies of a row edit. Individual rows also carry
    /// their own change stamp, available from `mechanic_version`.
    pub fn inputs_version(self) -> u64 {
        self.versions.inputs
    }
    pub fn planning_version(self) -> u64 {
        self.versions.planning
    }
    pub fn solve_version(self) -> u64 {
        self.versions.solve
    }
    pub fn mechanic_version(self, id: MechanicId) -> Option<u64> {
        let (_, entity) = lookup(self.w, self.id, id)?;
        Some(self.versions.inputs.max(guard::changed(self.w, entity)))
    }
    pub fn len(self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(self) -> bool {
        self.rows.is_empty()
    }
    pub fn index(self, id: MechanicId) -> Option<usize> {
        Some(lookup(self.w, self.id, id)?.0)
    }
    pub fn row_id(self, index: usize) -> Option<MechanicId> {
        Some(*part(self.w, *self.rows.get(index)?))
    }
    /// Borrow the committed rows in document order, including disabled rows.
    pub fn rows(self) -> impl ExactSizeIterator<Item = ReadRow<'a>> + DoubleEndedIterator + 'a {
        self.rows.iter().copied().map(row_reader(self.w))
    }
    /// Bind once for a non-contiguous set of table positions. An editor's
    /// positions can be out of date, unlike the indices in a full scan.
    pub fn row_reader(self) -> impl Fn(usize) -> Option<ReadRow<'a>> + 'a {
        let read = row_reader(self.w);
        move |index| self.rows.get(index).copied().map(&read)
    }

    /// Read in document order, including disabled rows.
    /// Panics for indices outside `0..self.len()`.
    pub fn row(self, index: usize) -> ReadRow<'a> {
        row_reader(self.w)(self.rows[index])
    }

    pub fn strict_source(self) -> bool {
        part::<rows::Constraints>(self.w, self.id).strict_source
    }
    pub fn strict_sink(self) -> bool {
        part::<rows::Constraints>(self.w, self.id).strict_sink
    }
    pub fn budgets(self) -> &'a [crate::analysis::Budget] {
        &part::<rows::Constraints>(self.w, self.id).budgets
    }
    pub(crate) fn balance_keys(self) -> impl Iterator<Item = &'a crate::flow::Resource> {
        flows::balance_keys(self.w, self.id)
    }
    pub fn external_input_count(self) -> usize {
        order::<ExternalInputId>(self.w, self.id).len()
    }
    pub fn expression_count(self) -> usize {
        order::<TargetExpressionId>(self.w, self.id).len()
    }
    pub fn target_count(self) -> usize {
        order::<TargetId>(self.w, self.id).len()
    }
    /// Panics for indices outside `0..self.target_count()`.
    pub fn target(self, index: usize) -> (Option<&'a Location>, &'a DualVar, f64) {
        let entity = order::<TargetId>(self.w, self.id)[index];
        let key = part::<crate::flow::Resource>(self.w, entity);
        (
            key.location.as_ref(),
            &key.flow,
            part::<rows::Amount>(self.w, entity).0,
        )
    }
}

// Bind the sparse columns once per ordered scan. The closure keeps
// borrowing the same publication even if another worker starts an edit.
pub(super) fn content_reader<'a>(world: &'a World) -> impl Fn(Entity) -> ReadContent<'a> + 'a {
    let local = mechanism::reader(world);
    let transport = world.reader::<Transport>();
    let platform = world.reader::<mechanism::CargoPlatform>();
    let item = world.reader::<mechanism::Item>();
    move |entity| match transport(entity) {
        None => ReadContent::Local(local(entity).expect("installed production roles")),
        Some(&direction) => ReadContent::Cargo(
            direction,
            item(entity).expect("cargo item").value(),
            &platform(entity).expect("cargo platform").0,
        ),
    }
}

pub(super) fn row_reader<'a>(world: &'a World) -> impl Fn(Entity) -> ReadRow<'a> + 'a {
    let content = content_reader(world);
    let id = world.reader::<MechanicId>();
    let enabled = world.reader::<Enabled>();
    let location = world.reader::<Location>();
    move |entity| ReadRow {
        id: *id(entity).expect("committed row id"),
        enabled: enabled(entity).expect("committed row state").0,
        location: location(entity),
        content: content(entity),
    }
}
