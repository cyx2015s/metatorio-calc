//! Borrowed views over the two existing document scopes. A transport row
//! is never presented to the local mechanic editor as a fictitious recipe.
use metatorio_core::{IdWithQuality, LocatedMechanic, Location, Mechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{analysis::AnalysisScope, *};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// Captured while the lock is held, then rendered without a lock. If a
/// worker owns the runtime, even the current text field stays interactive.
pub struct View {
    pub version: InputVersion,
    pub document: Arc<AppDocument>,
    pub dirty_projects: BTreeSet<ProjectId>,
    pub history: HistoryStatus,
    pub(crate) inspectors: Arc<metatorio_runtime::settings::InspectionRegistry>,
    contexts: HashMap<ProjectId, Arc<PrototypeStore>>,
    guards: HashMap<ProjectId, EditGuard>,
    versions: Arc<metatorio_runtime::state::Generations>,
}

impl View {
    pub fn capture(runtime: &Runtime) -> Self {
        let state = &runtime.state;
        let document = state.document_snapshot();
        Self {
            version: runtime.input_version(),
            dirty_projects: state.dirty_projects.clone(),
            history: state.history_status(),
            inspectors: state.inspection_registry().clone(),
            versions: state.generations(),
            guards: document
                .projects
                .iter()
                .map(|p| (p.id, runtime.edit_guard(p.id).expect("published project")))
                .collect(),
            contexts: document
                .projects
                .iter()
                .filter_map(|p| Some((p.id, runtime.context_arc(p.id).ok()?)))
                .collect(),
            document,
        }
    }
    pub fn guard(&self, project: ProjectId) -> Option<&EditGuard> {
        self.guards.get(&project)
    }

    pub(crate) fn current_row(&self, base: &EditGuard, scope: Scope, id: MechanicId) -> bool {
        self.guard(scope.project).is_some_and(|current| {
            !current.session.is_empty()
                && base.project == current.project
                && base.session == current.session
                && base.context_generation == current.context_generation
                && base.revision <= current.revision
                && self
                    .versions
                    .mechanic(scope.project, scope.target, id)
                    .is_some_and(|generation| base.revision >= generation)
        })
    }

    pub(crate) fn current_result(&self, result: &crate::solution::ResultView) -> bool {
        let scope = result.scope;
        self.context_store(scope.project).is_some()
            && scope.rows(self).is_some()
            && self.guard(scope.project).is_some_and(|g| {
                !g.session.is_empty() && Some(g.context_generation) == result.context_generation
            })
            && self
                .versions
                .solve(scope.project, scope.target)
                .is_some_and(|generation| {
                    result.revision >= generation && result.revision <= self.version.revision
                })
    }

    pub fn project(&self, id: ProjectId) -> Option<&ProjectDocument> {
        self.document
            .projects
            .iter()
            .find(|project| project.id == id)
    }
    pub fn context_store(&self, id: ProjectId) -> Option<&PrototypeStore> {
        self.contexts.get(&id).map(Arc::as_ref)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub project: ProjectId,
    pub target: AnalysisScope,
}

impl Scope {
    pub fn factory(project: ProjectId, id: FactoryId) -> Self {
        Self {
            project,
            target: AnalysisScope::Factory(id),
        }
    }

    pub fn universe(project: ProjectId, id: UniverseId) -> Self {
        Self {
            project,
            target: AnalysisScope::Universe(id),
        }
    }

    pub fn first(p: &ProjectDocument) -> Option<Self> {
        p.factories
            .first()
            .map(|f| Self::factory(p.id, f.id))
            .or_else(|| p.universes.first().map(|u| Self::universe(p.id, u.id)))
    }

    pub(crate) fn rows(self, state: &View) -> Option<Rows<'_>> {
        let project = state.project(self.project)?;
        Some(match self.target {
            AnalysisScope::Factory(id) => {
                Rows::Factory(project.factories.iter().find(|f| f.id == id)?)
            }
            AnalysisScope::Universe(id) => {
                Rows::Universe(project.universes.iter().find(|u| u.id == id)?)
            }
        })
    }

    fn address(
        self,
        action: impl FnOnce() -> FactoryAction,
        located: impl FnOnce() -> UniverseAction,
    ) -> AppMessage {
        let project = self.project;
        match self.target {
            AnalysisScope::Factory(factory) => AppMessage::Factory {
                project,
                factory,
                action: action(),
            },
            AnalysisScope::Universe(universe) => AppMessage::Universe {
                project,
                universe,
                action: located(),
            },
        }
    }

    pub fn edit(self, mechanic: MechanicId, action: MechanicAction) -> AppMessage {
        match self.target {
            AnalysisScope::Factory(factory) => AppMessage::Factory {
                project: self.project,
                factory,
                action: FactoryAction::Mechanic { mechanic, action },
            },
            AnalysisScope::Universe(universe) => AppMessage::Universe {
                project: self.project,
                universe,
                action: UniverseAction::Mechanic { mechanic, action },
            },
        }
    }

    pub fn toggle(self, mechanic: MechanicId, enabled: bool) -> AppMessage {
        self.address(
            || FactoryAction::MechanicList(MechanicListAction::SetEnabled { mechanic, enabled }),
            || UniverseAction::SetMechanicEnabled { mechanic, enabled },
        )
    }

    pub fn solve(self) -> AppMessage {
        self.address(
            || FactoryAction::Solve(SolveAction::Recompute),
            || UniverseAction::Solve(SolveAction::Recompute),
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Rows<'a> {
    Factory(&'a FactoryDocument),
    Universe(&'a UniverseDocument),
}

impl<'a> Rows<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Factory(f) => &f.name,
            Self::Universe(u) => &u.name,
        }
    }
    pub fn len(self) -> usize {
        match self {
            Self::Factory(f) => f.mechanics.len(),
            Self::Universe(u) => u.mechanics.len(),
        }
    }
    pub fn row(self, i: usize) -> Row<'a> {
        match self {
            Self::Factory(f) => {
                let e = &f.mechanics[i];
                Row {
                    id: e.id,
                    enabled: e.enabled,
                    location: None,
                    content: Content::Local(&e.mechanic),
                }
            }
            Self::Universe(u) => {
                let e = &u.mechanics[i];
                Row {
                    id: e.id,
                    enabled: e.enabled,
                    location: Some(e.mechanic.location()),
                    content: match &e.mechanic {
                        LocatedMechanic::Local(local) => Content::Local(&local.mechanic),
                        LocatedMechanic::RocketExport(cargo) => {
                            Content::Cargo("火箭发射", &cargo.item)
                        }
                        LocatedMechanic::OrbitalDrop(cargo) => {
                            Content::Cargo("轨道投送", &cargo.item)
                        }
                    },
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Content<'a> {
    Local(&'a Mechanic),
    Cargo(&'static str, &'a IdWithQuality),
}

#[derive(Clone, Copy)]
pub(crate) struct Row<'a> {
    pub id: MechanicId,
    pub enabled: bool,
    pub location: Option<&'a Location>,
    pub content: Content<'a>,
}

impl<'a> Row<'a> {
    pub fn title(self) -> &'a str {
        let m = match self.content {
            Content::Cargo(_, item) => return &item.id,
            Content::Local(m) => m,
        };
        match m {
            Mechanic::Mining(m) => &m.resource,
            Mechanic::FluidFuel(m) => &m.fluid,
            Mechanic::FluidHeat(m) => &m.fluid,
            Mechanic::TileExtract(m) => &m.tile,
            Mechanic::TileDispose(m) => &m.tile,
            _ => {
                let refs = m.references();
                refs.recipe
                    .or(refs.item)
                    .or(refs.machine)
                    .map_or("未配置", |id| &id.id)
            }
        }
    }

    pub fn detail(self) -> String {
        let mut parts = vec![];
        if let Some(location) = self.location {
            parts.push(location.to_string());
        }
        match self.content {
            Content::Cargo(direction, item) => {
                parts.push(direction.to_owned());
                if item.quality != "normal" {
                    parts.push(item.quality.clone());
                }
            }
            Content::Local(m) => {
                let refs = m.references();
                if let Some(machine) = refs.machine {
                    if machine.id != self.title() {
                        parts.push(machine.id.clone());
                    }
                    if machine.quality != "normal" {
                        parts.push(format!("机器 {}", machine.quality));
                    }
                }
                if let Some(product) = refs.recipe.or(refs.item)
                    && product.quality != "normal"
                {
                    parts.push(format!("产物 {}", product.quality));
                }
                if let Some(fuel) = refs.fuel {
                    match fuel {
                        metatorio_core::Fuel::Item { item } => {
                            parts.push(format!("燃料 {}", item.id))
                        }
                        metatorio_core::Fuel::Fluid { fluid, .. } => {
                            parts.push(format!("燃料 {fluid}"))
                        }
                    }
                }
                if let Some(modules) = refs.modules {
                    if !modules.modules.is_empty() {
                        parts.push(format!("插件 ×{}", modules.modules.len()));
                    }
                    if !modules.beacons.is_empty() {
                        parts.push(format!("信标组 ×{}", modules.beacons.len()));
                    }
                }
                if parts.is_empty() {
                    parts.push(format!("{:?}", MechanicKind::of(m)));
                }
            }
        }
        parts.join("  ·  ")
    }

    pub fn matches(self, needle: &str) -> bool {
        let contains = |s: &str| s.contains(needle) || s.to_lowercase().contains(needle);
        if contains(self.title()) || self.location.is_some_and(|loc| contains(&loc.to_string())) {
            return true;
        }
        match self.content {
            Content::Cargo(direction, item) => contains(direction) || contains(&item.quality),
            Content::Local(m) => m
                .references()
                .quality_ids()
                .any(|key| contains(&key.id) || contains(&key.quality)),
        }
    }
}
