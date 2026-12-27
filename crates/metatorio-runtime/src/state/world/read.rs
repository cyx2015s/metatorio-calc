//! Pinned, ordered access to a committed World. Row borrows and their
//! edit/solve stamps always refer to the same generation. File IDs are
//! stable across publications, entity handles are private to this view.
use super::*;
mod solve;
use metatorio_core::{DualVar, OrbitalCargoMechanic, mechanic::MechanicComponents};

#[derive(Clone)]
pub struct ReadSnapshot(DocumentWorld, u64);

impl RuntimeState {
    pub fn read_snapshot(&self) -> ReadSnapshot {
        ReadSnapshot(self.world.clone(), self.revision)
    }
}

impl ReadSnapshot {
    pub fn revision(&self) -> u64 {
        self.1
    }
    pub fn is_current(&self, state: &RuntimeState) -> bool {
        self.0.instance == state.document_instance() && self.1 == state.revision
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
    /// Build the file/IPC boundary value without borrowing the live runtime.
    pub fn export_document(&self) -> AppDocument {
        self.0.export()
    }

    pub fn export_project(&self, project: ProjectId) -> Result<ProjectDocument, RuntimeError> {
        self.0.export_project(project)
    }

    pub fn schema_version(&self) -> u32 {
        part::<Schema>(&self.0.w, self.0.root).version
    }

    pub fn projects(&self) -> impl ExactSizeIterator<Item = (ProjectId, &str)> {
        let w = &self.0.w;
        nodes::<ProjectId>(w, self.0.root)
            .map(move |id| (*part(w, id), part::<Title>(w, id).0.as_str()))
    }

    pub fn inspection_controls(&self) -> &[crate::settings::InspectionControl] {
        self.0.inspectors().controls()
    }

    pub fn project_name(&self, project: ProjectId) -> Option<&str> {
        Some(&part::<Title>(&self.0.w, self.0.project(project)?).0)
    }

    pub fn scopes(&self, project: ProjectId) -> impl Iterator<Item = (AnalysisScope, &str)> {
        let w = &self.0.w;
        self.0.project(project).into_iter().flat_map(move |p| {
            let name = move |id| part::<Title>(w, id).0.as_str();
            nodes::<FactoryId>(w, p)
                .map(move |id| (AnalysisScope::Factory(*part(w, id)), name(id)))
                .chain(
                    nodes::<UniverseId>(w, p)
                        .map(move |id| (AnalysisScope::Universe(*part(w, id)), name(id))),
                )
        })
    }

    pub fn scope(&self, project: ProjectId, target: AnalysisScope) -> Option<ReadScope<'_>> {
        let w = &self.0.w;
        let parent = self.0.project(project)?;
        let id = scope_id(w, parent, target)?;
        Some(ReadScope {
            w,
            id,
            rows: order::<MechanicId>(w, id),
            versions: self.0.dependencies(parent, id),
        })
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
            local_fields: builtin_settings()
                .overrides(w, scope)?
                .iter()
                .map(|entry| entry.key())
                .collect(),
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
    w: &'a World,
    id: Entity,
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

#[derive(Clone, Copy)]
pub enum ReadContent<'a> {
    Local(MechanicComponents<'a>),
    RocketExport(&'a OrbitalCargoMechanic),
    OrbitalDrop(&'a OrbitalCargoMechanic),
}

impl<'a> ReadScope<'a> {
    pub fn name(self) -> &'a str {
        &part::<Title>(self.w, self.id).0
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
    /// Read in document order, including disabled rows.
    /// Panics for indices outside `0..self.len()`.
    pub fn row(self, index: usize) -> ReadRow<'a> {
        use rows::Place;
        let entity = self.rows[index];
        let local = || {
            ReadContent::Local(mechanism::query(self.w, entity).expect("committed production row"))
        };
        let (location, content) = match self.w.get::<Place>(entity) {
            None => (None, local()),
            Some(Place::Local(at)) => (Some(at), local()),
            Some(Place::Export(cargo)) => (Some(&cargo.location), ReadContent::RocketExport(cargo)),
            Some(Place::Drop(cargo)) => (Some(&cargo.location), ReadContent::OrbitalDrop(cargo)),
        };
        ReadRow {
            id: *part(self.w, entity),
            enabled: part::<Enabled>(self.w, entity).0,
            location,
            content,
        }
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
        if let Some(t) = self.w.get::<FlowTarget>(entity) {
            (None, &t.flow, t.amount)
        } else {
            let t = part::<crate::LocatedTarget>(self.w, entity);
            (Some(&t.flow.location), &t.flow.flow, t.amount)
        }
    }
}
